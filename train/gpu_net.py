"""The network of the GPU tier: DeepFilterNet3 without look-ahead, with the three switches as inputs."""

from copy import deepcopy

import numpy as np
import torch
from torch import nn

from classes import REMOVE
from gpu_layers import (
    CHANNELS, DF_BINS, DF_TAPS, EMBEDDING, ERB_BANDS, HIDDEN, DfDecoder, Encoder, ErbDecoder, GroupedLinear,
    erb_widths,
)
from net import BINS, FRAME_SAMPLES, WINDOW_SAMPLES, Sizes, SoundNet, batch_axis

WINDOW = np.sin(
    np.pi / 2 * np.sin(np.pi * (np.arange(WINDOW_SAMPLES) + 0.5) / WINDOW_SAMPLES) ** 2).astype(np.float32)
KEPT_LEVEL = 0.99
SMOOTHED_FRAMES = 1000

# The app keeps these between two frames. Fresh ones are all zeros.
STATE = {
    "input": (1, FRAME_SAMPLES), "overlap": (1, FRAME_SAMPLES), "mean": (1, ERB_BANDS), "unit": (1, DF_BINS),
    "erb_conv0": (1, 1, 2, ERB_BANDS), "df_conv0": (1, 2, 2, DF_BINS), "df_convp": (1, CHANNELS, 4, DF_BINS),
    "low": (1, DF_TAPS - 1, DF_BINS, 2),
    "enc_gru": (1, 1, HIDDEN), "erb_gru": (2, 1, HIDDEN), "df_gru": (2, 1, HIDDEN),
}


def fresh_state(batch: int = 1, device="cpu") -> dict:
    return {name: torch.zeros(shape, device=device).repeat_interleave(batch, batch_axis(name))
            for name, shape in STATE.items()}


class GpuNet(SoundNet):
    def __init__(self):
        super().__init__(Sizes(low_bins=DF_BINS, taps=DF_TAPS, hidden=EMBEDDING), WINDOW)
        self.enc = Encoder()
        self.erb_dec = ErbDecoder()
        self.df_dec = DfDecoder()
        self.switch_enc, self.switch_erb, self.switch_df = (
            nn.Linear(len(REMOVE), EMBEDDING, bias=False) for _ in range(3))

        widths = torch.from_numpy(erb_widths())
        bands = torch.repeat_interleave(torch.arange(ERB_BANDS), widths)
        self.register_buffer("bands", bands, persistent=False)
        self.register_buffer("to_erb", nn.functional.one_hot(bands).float() / widths, persistent=False)
        self.register_buffer("mean_start", torch.linspace(-60, -90, ERB_BANDS)[None], persistent=False)
        self.register_buffer("unit_start", torch.linspace(0.001, 0.0001, DF_BINS)[None], persistent=False)

    @property
    def grus(self):
        return [self.enc.emb_gru.gru, self.erb_dec.emb_gru.gru, self.df_dec.df_gru.gru]

    def features(self, spectra, state, new):
        def smoothed(name, x, start):
            # Kept without its start value, as the app does, so a fresh one is all zeros.
            values = smooth(x, state[name] + start)
            new[name] = values[:, -1] - start
            return values

        # Upstream's spectra are half as large as ours.
        low, power = spectra[..., :DF_BINS] / 2, (spectra.real**2 + spectra.imag**2) / 4
        level_db = 10 * torch.log10(power @ self.to_erb + 1e-10)
        feat_erb = (level_db - smoothed("mean", level_db, self.mean_start)) / 40
        # Half a minute of digital silence takes this down to zero.
        unit = smoothed("unit", low.abs(), self.unit_start).clamp(min=1e-12)
        return feat_erb, torch.view_as_real(low / unit.sqrt())

    def think(self, feat_erb, feat_df, switches, state, new):
        """Real numbers in and out, ONNX knows no complex ones. Fills 'new' with the next state."""
        enc, erb, df = self.enc, self.erb_dec, self.df_dec

        def convolve(name, layer, x):
            joined = torch.cat([state[name], x], 2)
            new[name] = joined[:, :, -layer.past :]
            return layer(joined)

        e0 = convolve("erb_conv0", enc.erb_conv0, feat_erb[:, None])
        e1 = enc.erb_conv1(e0)
        e2 = enc.erb_conv2(e1)
        e3 = enc.erb_conv3(e2)
        c0 = convolve("df_conv0", enc.df_conv0, feat_df.permute(0, 3, 1, 2))
        c1 = enc.df_fc_emb(enc.df_conv1(c0).permute(0, 2, 3, 1).flatten(2))
        seen = self.drop(e3.permute(0, 2, 3, 1).flatten(2) + c1) + self.switch_enc(switches)[:, None]
        hidden, new["enc_gru"] = enc.emb_gru(seen, state["enc_gru"])
        known = self.drop(hidden)

        x, new["erb_gru"] = erb.emb_gru(known + self.switch_erb(switches)[:, None], state["erb_gru"])
        x = x.unflatten(2, (ERB_BANDS // 4, CHANNELS)).permute(0, 3, 1, 2)
        x = erb.convt3(erb.conv3p(e3) + x)
        x = erb.convt2(erb.conv2p(e2) + x)
        x = erb.convt1(erb.conv1p(e1) + x)
        gains = erb.conv0_out(erb.conv0p(e0) + x)[:, 0]

        for_df = known + self.switch_df(switches)[:, None]
        x, new["df_gru"] = df.df_gru(for_df, state["df_gru"])
        x = x + df.df_skip(for_df)
        path = convolve("df_convp", df.df_convp, c0).permute(0, 2, 3, 1)
        taps = (df.df_out(x).unflatten(2, (DF_BINS, DF_TAPS * 2)) + path).unflatten(3, (DF_TAPS, 2))
        return gains, taps, df.df_fc_a(x), hidden

    def decide(self, frames, spectra, switches, memory=None):
        """Returns gains per bin, filter taps, what the encoder knows, and the next memory."""
        state, new = memory or fresh_state(len(spectra), spectra.device), {}
        gains, taps, alpha, hidden = self.think(*self.features(spectra, state, new), switches, state, new)
        per_bin = torch.cat([(1 - alpha).expand(-1, -1, DF_BINS), gains[..., self.bands[DF_BINS:]]], -1)
        # Upstream counts taps from the oldest frame, we count from the newest.
        newest_first = torch.view_as_complex(taps.contiguous()).flip(-1).transpose(-1, -2)

        # 'think' hands out views, and a view would hold the whole piece in memory.
        return per_bin, alpha[..., None] * newest_first, hidden, {name: value.clone() for name, value in new.items()}

    def stream(self, switches):
        step, state = Step(self), list(fresh_state().values())
        flags = torch.tensor([switches], dtype=torch.float32)

        @torch.inference_mode()
        def push(frame):
            nonlocal state
            last_input = state[0]
            out, *state = step(torch.from_numpy(frame)[None], flags, *state)
            return (out if any(switches) else last_input)[0].numpy()

        return push


def smooth(x, start):
    """Runs s = kept * s + (1 - kept) * x over the frames, a block at a time instead of a loop."""
    steps = torch.arange(min(x.shape[1], SMOOTHED_FRAMES), device=x.device)
    ages = steps[:, None] - steps
    weights = torch.where(ages >= 0, (1 - KEPT_LEVEL) * KEPT_LEVEL ** ages.clamp_min(0), 0.0)
    fading = KEPT_LEVEL ** (steps[:, None] + 1.0)

    blocks, last = [], start[:, None]
    for block in x.split(SMOOTHED_FRAMES, 1):
        count = block.shape[1]
        blocks.append(weights[:count, :count] @ block + fading[:count] * last)
        last = blocks[-1][:, -1:]
    return torch.cat(blocks, 1)


class Grouped(nn.Module):
    """A grouped linear layer for one frame, written as a plain product instead of an einsum."""

    def __init__(self, layer: GroupedLinear):
        super().__init__()
        self.groups = layer.groups
        self.weight = layer.weight

    def forward(self, x):
        return (x.reshape(self.groups, 1, -1) @ self.weight).reshape(1, 1, -1)


class Step(nn.Module):
    """One frame of sound in and out in real numbers and fixed sizes. This becomes the ONNX file."""

    def __init__(self, net: GpuNet):
        super().__init__()
        self.net = net = deepcopy(net).cpu().eval()
        for module in list(net.modules()):
            for name, child in module.named_children():
                if isinstance(child, GroupedLinear):
                    setattr(module, name, Grouped(child))

        turn = 2 * np.pi * np.outer(np.arange(WINDOW_SAMPLES), np.arange(BINS)) / WINDOW_SAMPLES
        window = net.window.double().numpy()[:, None]
        once = np.where((np.arange(BINS) == 0) | (np.arange(BINS) == BINS - 1), 1, 2)
        for name, matrix in {
            "to_real": window * np.cos(turn) / WINDOW_SAMPLES, "to_imag": -window * np.sin(turn) / WINDOW_SAMPLES,
            "from_real": (window * np.cos(turn) * once).T, "from_imag": (-window * np.sin(turn) * once).T,
        }.items():
            self.register_buffer(name, torch.from_numpy(matrix.astype(np.float32)))
        self.register_buffer("to_bins", (net.to_erb > 0).float().T[:, DF_BINS:])

    def forward(self, samples, switches, *state):
        state, new = dict(zip(STATE, state, strict=True)), {"input": samples}

        def smoothed(name, x, start):
            # Kept without its start value, so that a fresh state can be all zeros.
            value = KEPT_LEVEL * (state[name] + start) + (1 - KEPT_LEVEL) * x
            new[name] = value - start
            return value

        frame = torch.cat([state["input"], samples], 1)
        real, imag = frame @ self.to_real, frame @ self.to_imag
        power = real**2 + imag**2
        low = torch.stack([real[:, :DF_BINS], imag[:, :DF_BINS]], -1)
        level_db = 10 / np.log(10) * torch.log(power @ self.net.to_erb + 1e-10)
        feat_erb = (level_db - smoothed("mean", level_db, self.net.mean_start)) / 40
        unit = smoothed("unit", power[:, :DF_BINS].sqrt(), self.net.unit_start)
        gains, taps, alpha, _ = self.net.think(
            feat_erb[:, None], (low / unit.sqrt()[..., None])[:, None], switches, state, new)

        joined = torch.cat([state["low"], low[:, None]], 1)
        new["low"] = joined[:, 1:]
        taps = taps[0, 0].permute(1, 0, 2)
        past_real, past_imag, tap_real, tap_imag = joined[0, ..., 0], joined[0, ..., 1], taps[..., 0], taps[..., 1]
        filtered_real = (past_real * tap_real - past_imag * tap_imag).sum(0, keepdim=True)
        filtered_imag = (past_real * tap_imag + past_imag * tap_real).sum(0, keepdim=True)
        alpha, high = alpha[0], gains[0] @ self.to_bins
        real = torch.cat([low[..., 0] + alpha * (filtered_real - low[..., 0]), real[:, DF_BINS:] * high], 1)
        imag = torch.cat([low[..., 1] + alpha * (filtered_imag - low[..., 1]), imag[:, DF_BINS:] * high], 1)

        piece = real @ self.from_real + imag @ self.from_imag
        new["overlap"] = piece[:, FRAME_SAMPLES:]
        return piece[:, :FRAME_SAMPLES] + state["overlap"], *(new[name] for name in STATE)
