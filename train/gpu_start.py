"""Makes the weights gpu_train.py starts from, out of the published DeepFilterNet3. Needs a free GPU."""

import argparse
import io
import math
import time
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import torch
from torch import nn
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

from data_get import fetch, verify
from data_prep import RATE_HZ
from desktop import claim_the_gpu, give_way_to_the_desktop, the_owner_needs_the_gpu
from gpu_layers import DF_TAPS
from gpu_net import GpuNet
from mix import STEMS, Mixer, target_of
from net import FRAME_SAMPLES
from paths import ARCHIVES, RUNS
from train import STEPS_PER_LOOK, STEPS_PER_VAL, rate_at, save, write_log

COMMIT = "7b14b895fe7fc42cab72b4a4c1e49c982bd6404b"
URL = f"https://raw.githubusercontent.com/Rikorose/DeepFilterNet/{COMMIT}/models/DeepFilterNet3.zip"
ZIP_BYTES = 7986207
ZIP_SHA256 = "49c52edc8947ae1f9bf50d81530beaf3a2c3245aeaf34b6f31ff535cd22284d2"
CHECKPOINT = "DeepFilterNet3/checkpoints/model_120.ckpt.best"
# The noise estimate of upstream, and matrices we work out ourselves.
UNUSED = {"erb_fb", "mask.erb_inv_fb", "enc.lsnr_fc.0.weight", "enc.lsnr_fc.0.bias"}

BATCH = 10
SECONDS = 4
WORKERS = 4
HELD_OUT_MIXES = 256
ODDS = (0.7, 0.45, 0.45, 0.35, 0.5)
PEAK_RATE, LOWEST_RATE = 5e-4, 0.02
STFT_SIZES = (256, 512, 1024, 2048)
COMPRESSION = 0.3


def get_published() -> dict:
    path = ARCHIVES / "DeepFilterNet3.zip"
    ARCHIVES.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(1) as pool:
        fetch([URL], path, ZIP_BYTES, pool)
    verify(path, "sha256", ZIP_SHA256)
    return read_published(path)


def read_published(archive: Path | io.BytesIO) -> dict:
    with zipfile.ZipFile(archive) as packed:
        return torch.load(io.BytesIO(packed.read(CHECKPOINT)), map_location="cpu", weights_only=True)


@torch.no_grad()
def adapted(published: dict) -> GpuNet:
    """Takes the look-ahead of two frames away and adds switches that say nothing yet."""
    net = GpuNet()
    missing, surplus = net.load_state_dict(
        {name: value for name, value in published.items() if name not in UNUSED}, strict=False)
    if surplus or any(not name.startswith("switch_") for name in missing):
        raise SystemExit(f"these are not the weights of DeepFilterNet3: missing {missing}, surplus {surplus}")

    # The tap of the answered frame was the middle one, now it is the newest.
    shift = 2 * 2
    weight, path = net.df_dec.df_out[0].weight, net.df_dec.df_convp
    weight.copy_(weight.unflatten(2, (-1, DF_TAPS * 2)).roll(shift, -1).flatten(2))
    path[2].weight.copy_(path[2].weight.roll(shift, 0))
    for name in ("weight", "bias", "running_mean", "running_var"):
        getattr(path[3], name).copy_(getattr(path[3], name).roll(shift, 0))

    for layer in (net.switch_enc, net.switch_erb, net.switch_df, net.df_dec.df_fc_a[0]):
        layer.weight.zero_()
    net.df_dec.df_fc_a[0].bias.fill_(3)
    return net


class PlainStems(IterableDataset):
    """Mixes without the hard cases. A count gives the same mixes each time, none never ends."""

    def __init__(self, split: str, seed: int, count: int | None = None):
        self.split, self.seed, self.count = split, seed, count

    def __iter__(self):
        mixer, worker = Mixer(self.split), get_worker_info()
        index, step = (worker.id, worker.num_workers) if worker else (0, 1)
        while self.count is None or index < self.count:
            rng = np.random.default_rng([self.seed, index])
            index += step
            parts = [name for name, odds in zip(STEMS, ODDS, strict=True) if rng.random() < odds and mixer.has(name)]
            yield torch.from_numpy(mixer.example(rng, parts, SECONDS * RATE_HZ)[0])


class SpectralLoss(nn.Module):
    """The upstream loss: compressed magnitudes and compressed complex values at four sizes."""

    def __init__(self):
        super().__init__()
        for size in STFT_SIZES:
            self.register_buffer(f"window_{size}", torch.hann_window(size), persistent=False)

    def compressed(self, wav, size):
        spec = torch.stft(wav, size, size // 4, window=getattr(self, f"window_{size}"),
                          normalized=True, return_complex=True)
        magnitude = (spec.real**2 + spec.imag**2 + 1e-12).sqrt()
        return magnitude**COMPRESSION, spec * magnitude ** (COMPRESSION - 1)

    def forward(self, out, target):
        """Returns one loss per example."""
        total = 0
        for size in STFT_SIZES:
            out_level, out_spec = self.compressed(out, size)
            level, spec = self.compressed(target, size)
            total = total + ((out_level - level) ** 2).mean((1, 2))
            total = total + (torch.view_as_real(out_spec - spec) ** 2).mean((1, 2, 3))
        return 500 * total


def random_switches(count: int, device, generator=None) -> torch.Tensor:
    switches = (torch.rand(count, 3, device=device, generator=generator) < 0.6).float()
    idle = switches.sum(1) == 0
    switches[idle, torch.randint(3, (int(idle.sum()),), device=device, generator=generator)] = 1
    return switches


def late(wav):
    return nn.functional.pad(wav, (FRAME_SAMPLES, 0))[..., : wav.shape[-1]]


def losses_of(net, loss_of, stems, switches):
    return loss_of(net(stems.sum(1), switches), late(target_of(stems, switches)))


@torch.inference_mode()
def validate(net, loss_of, batches: list, device: str) -> float:
    net.eval()
    losses = []
    for number, stems in enumerate(batches):
        generator = torch.Generator(device).manual_seed(number)
        losses.append(losses_of(net, loss_of, stems.to(device), random_switches(len(stems), device, generator)))
    net.train()
    return float(torch.cat(losses).mean())


def fit(run: str, published: dict, hours: float, device: str = "cuda") -> None:
    folder = RUNS / run
    if (folder / "best.pt").exists():
        raise SystemExit(f"{folder} holds weights already. Take another name")
    folder.mkdir(parents=True, exist_ok=True)

    torch.manual_seed(0)
    net, loss_of = adapted(published).to(device).train(), SpectralLoss().to(device)
    optimizer = torch.optim.AdamW(net.parameters(), PEAK_RATE, weight_decay=1e-4)
    held_out = list(DataLoader(PlainStems("val", 0, HELD_OUT_MIXES), 16))
    batches = DataLoader(PlainStems("train", 1), BATCH, num_workers=WORKERS, pin_memory=device == "cuda")

    best, since, start = math.inf, [], time.perf_counter()
    for step, loaded in enumerate(batches, 1):
        share = (time.perf_counter() - start) / (hours * 3600)
        for group in optimizer.param_groups:
            group["lr"] = rate_at(share, step - 1, PEAK_RATE, LOWEST_RATE)
        # Every mix comes with two switch settings, or the net could ignore them.
        stems = loaded.to(device, non_blocking=True).repeat(2, 1, 1)
        loss = losses_of(net, loss_of, stems, random_switches(len(stems), device)).mean()
        optimizer.zero_grad(set_to_none=True)
        loss.backward()
        if torch.isfinite(nn.utils.clip_grad_norm_(net.parameters(), 1.0)):
            optimizer.step()
        since.append(loss.detach())

        is_over = share >= 1
        if device == "cuda" and step % STEPS_PER_LOOK == 0:
            is_over |= the_owner_needs_the_gpu()
        if step % STEPS_PER_VAL and not is_over:
            continue
        value = validate(net, loss_of, held_out, device)
        write_log(folder / "log.csv", {
            "step": step, "minutes": round((time.perf_counter() - start) / 60, 2),
            "loss": round(float(torch.stack(since).mean()), 4), "validation": round(value, 4),
        })
        since.clear()
        if value < best:
            best = value
            save({"net": net.state_dict(), "step": step}, folder / "best.pt")
        if is_over:
            return


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that gets the weights")
    parser.add_argument("--hours", type=float, required=True)
    args = parser.parse_args()

    give_way_to_the_desktop()
    published = get_published()
    claim_the_gpu()
    fit(args.run, published, args.hours)


if __name__ == "__main__":
    main()
