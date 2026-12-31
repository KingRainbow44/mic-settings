"""The small causal network of the CPU path, and what the GPU one shares with it."""

from dataclasses import dataclass

import numpy as np
import torch
from torch import nn
from torch.nn import functional

FRAME_SAMPLES = 480
WINDOW_SAMPLES = 2 * FRAME_SAMPLES
BINS = FRAME_SAMPLES + 1
BIN_HZ = 50

WINDOW = np.sin(np.pi * (np.arange(WINDOW_SAMPLES) + 0.5) / WINDOW_SAMPLES).astype(np.float32)


@dataclass(frozen=True)
class Sizes:
    bands: int = 48
    low_bins: int = 96
    taps: int = 3
    blocks: int = 16
    hidden: int = 256
    layers: int = 2

    @property
    def features(self) -> int:
        return self.bands + 2 * self.low_bins + self.blocks + 3

    @property
    def filter_values(self) -> int:
        return 2 * self.taps * self.low_bins


def band_centres(bands: int) -> np.ndarray:
    """Returns bin numbers spaced like hearing, but never closer than two bins."""

    def erb(bin_number: float) -> float:
        return 21.4 * np.log10(1 + 0.00437 * bin_number * BIN_HZ)

    def walk(step_erb: float) -> list[float]:
        centres = [0.0]
        for _ in range(bands - 1):
            up_hz = (10 ** ((erb(centres[-1]) + step_erb) / 21.4) - 1) / 0.00437
            centres.append(max(centres[-1] + 2, up_hz / BIN_HZ))
        return centres

    low, high = 0.0, 5.0
    for _ in range(60):
        middle = (low + high) / 2
        low, high = (middle, high) if walk(middle)[-1] < BINS - 1 else (low, middle)
    return np.round(walk(high)).astype(np.int64)


def band_spread(centres: np.ndarray) -> np.ndarray:
    """Returns [bins, bands], which draws a gain per band out to the bins."""
    bins = np.arange(BINS)
    return np.stack([np.interp(bins, centres, row) for row in np.eye(len(centres))], 1).astype(np.float32)


def batch_axis(name: str) -> int:
    """PyTorch puts the layers of a GRU's state in front of the batch."""
    return 1 if name.endswith("gru") else 0


class SoundNet(nn.Module):
    """Holds what both networks share: sound to spectra, gains and a filter on them, and back."""

    def __init__(self, sizes: Sizes, window: np.ndarray):
        super().__init__()
        self.sizes = sizes
        spread = torch.from_numpy(band_spread(band_centres(sizes.bands)))
        self.register_buffer("window", torch.from_numpy(window), persistent=False)
        self.register_buffer("spread", spread, persistent=False)
        self.register_buffer("gather", spread / spread.sum(0), persistent=False)
        # Only the trainer raises this.
        self.drop = nn.Dropout(0.0)

    def spectra(self, wav, last_input=None):
        """'last_input' is the frame before this sound. Without it there was silence."""
        if last_input is None:
            last_input = wav.new_zeros(*wav.shape[:-1], FRAME_SAMPLES)
        frames = torch.cat([last_input, wav], -1).unfold(-1, WINDOW_SAMPLES, FRAME_SAMPLES)
        return frames, torch.fft.rfft(frames * self.window) / FRAME_SAMPLES

    def with_past(self, spectra, last_low=None):
        """Puts the low bins of the frames before this sound in front of its own."""
        low = spectra[..., : self.sizes.low_bins]
        if last_low is None:
            last_low = low.new_zeros(*low.shape[:-2], self.sizes.taps - 1, low.shape[-1])
        return torch.cat([last_low, low], -2)

    def newest_low(self, spectra, last_low=None):
        """Returns what 'with_past' needs in front of the next sound."""
        return self.with_past(spectra, last_low)[..., 1 - self.sizes.taps :, :]

    def apply_to(self, spectra, gains, taps, last_low=None):
        """Also takes the spectra of one stem, to see what these gains do to it alone."""
        cleaned = spectra * gains
        low, oldest = self.with_past(spectra, last_low), self.sizes.taps - 1
        past = torch.stack([
            low[..., oldest - tap : low.shape[-2] - tap, :] for tap in range(self.sizes.taps)
        ], -2)
        fixed = cleaned[..., : self.sizes.low_bins] + (taps * past).sum(-2)

        return torch.cat([fixed, cleaned[..., self.sizes.low_bins :]], -1)

    def sound(self, spectra, overlap=None):
        """Returns the sound, and the half of the last window that goes into the next frame."""
        pieces = torch.fft.irfft(spectra * FRAME_SAMPLES, n=WINDOW_SAMPLES) * self.window
        if overlap is None:
            overlap = torch.zeros_like(pieces[:, 0, :FRAME_SAMPLES])
        late = torch.cat([overlap[:, None], pieces[..., FRAME_SAMPLES:]], 1)
        return (pieces[..., :FRAME_SAMPLES] + late[:, :-1]).flatten(1), late[:, -1]

    def go_on(self, wav, switches, state: dict):
        """Cleans the sound that follows on 'state', and returns the next one. A fresh one is empty."""
        frames, spectra = self.spectra(wav, state.get("input"))
        gains, taps, _, memory = self.decide(frames, spectra, switches, state.get("memory"))
        cleaned = self.apply_to(spectra, gains, taps, state.get("low"))
        chosen = torch.where(switches.any(1)[:, None, None], cleaned, spectra)
        out, overlap = self.sound(chosen, state.get("overlap"))
        return out, {"input": wav[:, -FRAME_SAMPLES:], "overlap": overlap, "memory": memory,
                     "low": self.newest_low(spectra, state.get("low"))}

    def forward(self, wav, switches):
        """Takes whole frames, [batch, samples] and [batch, 3]. The output is one frame late."""
        return self.go_on(wav, switches, {})[0]


class Net(SoundNet):
    """Gains per band from two GRUs, and a complex filter on the low bins."""

    def __init__(self, sizes: Sizes = Sizes()):
        super().__init__(sizes, WINDOW)
        self.encode = nn.Linear(sizes.features, sizes.hidden)
        self.grus = nn.ModuleList(
            nn.GRU(sizes.hidden, sizes.hidden, batch_first=True) for _ in range(sizes.layers))
        self.gains = nn.Linear(sizes.hidden, sizes.bands)
        self.filter = nn.Linear(sizes.hidden, sizes.filter_values)
        nn.init.zeros_(self.filter.weight)
        nn.init.zeros_(self.filter.bias)

    def features(self, frames, spectra, switches):
        low_bins, blocks = self.sizes.low_bins, self.sizes.blocks
        power = spectra.real**2 + spectra.imag**2
        bands = (torch.log10(power @ self.gather + 1e-12) + 6) / 2
        low = spectra[..., :low_bins]
        squeeze = 4 * (power[..., :low_bins] + 1e-12) ** -0.35
        steps = functional.pad(frames[..., 1:] - frames[..., :-1], (1, 0))
        levels = (torch.log10(steps.unflatten(-1, (blocks, -1)).square().mean(-1) + 1e-10) + 6) / 2

        return torch.cat([bands, low.real * squeeze, low.imag * squeeze, levels, switches], -1)

    def decide(self, frames, spectra, switches, memory=None):
        """Returns gains per bin, filter taps, what the last layer knows, and the next memory."""
        wide = switches[:, None].expand(-1, spectra.shape[1], -1)
        hidden = torch.relu(self.encode(self.features(frames, spectra, wide)))
        new = {}
        for number, gru in enumerate(self.grus):
            name = f"{number}_gru"
            found, new[name] = gru(self.drop(hidden), memory[name] if memory else None)
            hidden = hidden + self.drop(found)

        gains = torch.sigmoid(self.gains(hidden)) @ self.spread.T
        taps = torch.tanh(self.filter(hidden)).unflatten(-1, (self.sizes.taps, self.sizes.low_bins, 2))
        return gains, torch.view_as_complex(taps.contiguous()), hidden, new

    def stream(self, switches):
        return Stepper(self, switches).push


def sigmoid(x):
    return 1 / (1 + np.exp(-x))


class Stepper:
    """The same network one frame at a time in plain numpy, written the way Rust would do it."""

    def __init__(self, net: Net, switches):
        self.weights = {name: value.detach().cpu().numpy() for name, value in net.state_dict().items()}
        self.sizes = sizes = net.sizes
        self.switches = np.array(switches, np.float32)
        self.spread = net.spread.cpu().numpy()
        self.gather = net.gather.cpu().numpy()
        self.hidden = [np.zeros(sizes.hidden, np.float32) for _ in range(sizes.layers)]
        self.last_input = np.zeros(FRAME_SAMPLES, np.float32)
        self.tail = np.zeros(FRAME_SAMPLES, np.float32)
        self.past = np.zeros((sizes.taps, sizes.low_bins), np.complex64)

    def dense(self, name, x):
        return self.weights[f"{name}.weight"] @ x + self.weights[f"{name}.bias"]

    def gru(self, number, x):
        weights, old, name = self.weights, self.hidden[number], f"grus.{number}"
        from_input = weights[f"{name}.weight_ih_l0"] @ x + weights[f"{name}.bias_ih_l0"]
        from_old = weights[f"{name}.weight_hh_l0"] @ old + weights[f"{name}.bias_hh_l0"]
        reset_in, update_in, fresh_in = np.split(from_input, 3)
        reset_old, update_old, fresh_old = np.split(from_old, 3)
        update = sigmoid(update_in + update_old)
        # PyTorch applies the reset gate after the matrix, most write-ups before.
        fresh = np.tanh(fresh_in + sigmoid(reset_in + reset_old) * fresh_old)
        self.hidden[number] = (1 - update) * fresh + update * old

        return self.hidden[number]

    def features(self, frame, spectrum):
        low = spectrum[: self.sizes.low_bins]
        power = spectrum.real**2 + spectrum.imag**2
        bands = (np.log10(power @ self.gather + np.float32(1e-12)) + 6) / 2
        squeeze = 4 * (power[: len(low)] + np.float32(1e-12)) ** np.float32(-0.35)
        steps = np.diff(frame, prepend=frame[:1]).reshape(self.sizes.blocks, -1)
        levels = (np.log10(np.mean(steps**2, 1) + np.float32(1e-10)) + 6) / 2

        return np.concatenate([bands, low.real * squeeze, low.imag * squeeze, levels, self.switches])

    def hear(self, new):
        """Takes the next frame, returns its spectrum and what goes into the network."""
        frame = np.concatenate([self.last_input, new])
        self.last_input = new.copy()
        spectrum = np.fft.rfft(frame * WINDOW) / np.float32(FRAME_SAMPLES)
        self.past = np.concatenate([spectrum[None, : self.sizes.low_bins], self.past[:-1]])

        return spectrum, self.features(frame, spectrum)

    def network(self, features):
        hidden = np.maximum(self.dense("encode", features), 0)
        for number in range(self.sizes.layers):
            hidden = hidden + self.gru(number, hidden)
        return sigmoid(self.dense("gains", hidden)), np.tanh(self.dense("filter", hidden))

    def sound(self, spectrum, gains, taps):
        cleaned = spectrum
        if self.switches.any():
            taps = taps.reshape(self.sizes.taps, self.sizes.low_bins, 2)
            cleaned = spectrum * (self.spread @ gains)
            cleaned[: self.sizes.low_bins] += ((taps[..., 0] + 1j * taps[..., 1]) * self.past).sum(0)

        piece = np.fft.irfft(cleaned * FRAME_SAMPLES, WINDOW_SAMPLES).astype(np.float32) * WINDOW
        out = piece[:FRAME_SAMPLES] + self.tail
        self.tail = piece[FRAME_SAMPLES:]
        return out

    def push(self, new):
        spectrum, features = self.hear(new)
        return self.sound(spectrum, *self.network(features))


class Remover:
    """What the scorer asks of a remover."""

    delay_samples = FRAME_SAMPLES
    samples_per_step = 1000 * FRAME_SAMPLES

    def __init__(self, net: SoundNet, name: str):
        self.net = net
        self.name = name
        self.parameter_count = sum(value.numel() for value in net.parameters())

    def batch(self, wav):
        whole = -(-len(wav) // FRAME_SAMPLES) * FRAME_SAMPLES
        padded = np.pad(wav, (0, whole - len(wav))).astype(np.float32)
        return torch.from_numpy(padded)[None].to(self.net.window.device)

    def switches(self, switches):
        return torch.tensor([switches], dtype=torch.float32, device=self.net.window.device)

    @torch.inference_mode()
    def listen(self, history, switches) -> dict:
        """Returns the state after a history of whole frames, however long it is."""
        state = {}
        for wav in self.batch(history).split(self.samples_per_step, 1):
            state = self.net.go_on(wav, self.switches(switches), state)[1]
        return state

    @torch.inference_mode()
    def process(self, wav, switches, state: dict | None = None):
        out = self.net.go_on(self.batch(wav), self.switches(switches), state or {})[0]
        return out[0, : len(wav)].cpu().numpy()

    @torch.inference_mode()
    def leftover(self, mix, stem, switches, state: dict | None = None):
        """Returns what the gains for this mix leave of one stem. Some switch has to be on."""
        net, state = self.net, state or {}
        frames, spectra = net.spectra(self.batch(mix), state.get("input"))
        gains, taps, *_ = net.decide(frames, spectra, self.switches(switches), state.get("memory"))
        # The stem starts with the mix, so its own past is silence.
        out, _ = net.sound(net.apply_to(net.spectra(self.batch(stem))[1], gains, taps))
        return out[0, : len(stem)].cpu().numpy()

    def stream(self, switches):
        return self.net.stream(switches)
