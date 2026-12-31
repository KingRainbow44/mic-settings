"""Trains the small network that runs on the CPU. Needs a free GPU."""

import argparse
import copy
import csv
import math
import time
from collections import defaultdict
from pathlib import Path

import torch

from desktop import claim_the_gpu, give_way_to_the_desktop, the_owner_needs_the_gpu
from losses import all_losses
from mix import STEMS, Mixer, make_examples
from net import Net, Remover, SoundNet
from paths import RUNS
from score import CLICKS_ALONE, LIMIT_MEASURE, LOST, score_examples, summarise, verdict
from training_mixes import Streams, tape_loader

LOADED_BATCH = 32
WORKERS = 4
# The loader is slower than the GPU, so we mix the stems of a batch in more than one way.
MIXES_PER_BATCH = 4
WARMUP_STEPS = 500
AVERAGE = 0.999
# Without this the network learns the few mouse recordings by heart.
DROPOUT = 0.15
STEPS_PER_LOOK = 200
STEPS_PER_VAL = 1000
VAL_SEED = 99
VAL_COUNTS = dict.fromkeys((key.split("/")[1] for key in CLICKS_ALONE.values()), 5) | {
    "keyboard_under_speech": 48, "mouse_under_speech": 36, "keyboard_only": 16, "mouse_only": 16,
    "click_like_keep_with_clicks": 48, "everything": 48,
}


def rate_at(share: float, step: int, peak: float, lowest: float) -> float:
    """Warms up, then falls along a cosine to 'lowest', a share of the peak."""
    fallen = (1 + math.cos(math.pi * min(share, 1))) / 2
    return peak * min((step + 1) / WARMUP_STEPS, 1) * (lowest + (1 - lowest) * fallen)


def save(state: dict, path: Path) -> None:
    """Writes beside the old file first, so a run that is killed here still has one."""
    partial = path.with_suffix(".partial")
    torch.save(state, partial)
    partial.replace(path)


class Trainer:
    peak_rate, lowest_rate = 1.5e-3, 0.01
    step_batch = LOADED_BATCH

    def __init__(self, device: str):
        torch.manual_seed(0)
        self.net = self.first_net().to(device)
        sizes = self.net.sizes
        # The quiz head is for training only, it never gets exported.
        self.quiz = torch.nn.Linear(sizes.hidden, sizes.bands * len(STEMS)).to(device)
        self.net.drop.p = DROPOUT
        self.average = copy.deepcopy(self.net).eval()
        for gru in self.average.grus:
            gru.flatten_parameters()
        self.weights = [*self.net.parameters(), *self.quiz.parameters()]
        self.optimizer = torch.optim.AdamW(self.weights, self.peak_rate, weight_decay=1e-2)
        self.step = 0
        # The streams of each loader worker, because every worker plays its own recordings.
        self.streams = {}

    def first_net(self) -> SoundNet:
        return Net()

    def streams_of(self, worker: int, slots: int) -> list[Streams]:
        if worker not in self.streams:
            count, device = min(self.step_batch, slots), self.net.window.device
            self.streams[worker] = [Streams(count, slots, device) for _ in range(MIXES_PER_BATCH * slots // count)]
        return self.streams[worker]

    def losses(self, stems, target, switches, past) -> tuple[dict, dict]:
        return all_losses(self.net, self.quiz, stems, target, switches, past)

    def learn(self, streams: Streams, tapes, as_recorded, rate: float) -> dict:
        for group in self.optimizer.param_groups:
            group["lr"] = rate
        mixed = streams.advance(tapes, as_recorded)
        parts, streams.past = self.losses(*mixed, streams.past)
        self.optimizer.zero_grad(set_to_none=True)
        sum(parts.values()).backward()
        if torch.isfinite(torch.nn.utils.clip_grad_norm_(self.weights, 1.0)):
            self.optimizer.step()
            with torch.no_grad():
                share = 1 - min(AVERAGE, (self.step + 1) / (self.step + 10))
                torch._foreach_lerp_(list(self.average.parameters()), list(self.net.parameters()), share)
        else:
            # What broke this step may sit in the memory, and would break every later one.
            streams.start_over()
        self.step += 1

        return {name: value.detach() for name, value in parts.items()}

    def save(self, folder: Path, spent_s: float) -> None:
        state = {"net": self.average.state_dict(), "sizes": vars(self.net.sizes), "step": self.step}
        # The validation mice are too few to pick a step by, so we take the newest.
        save(state, folder / "best.pt")
        save(state | {
            "live": self.net.state_dict(), "quiz": self.quiz.state_dict(),
            "optimizer": self.optimizer.state_dict(), "spent_s": spent_s,
            "streams": {worker: [streams.state() for streams in played] for worker, played in self.streams.items()},
            "random": torch.get_rng_state(),
            "gpu_random": torch.cuda.get_rng_state() if self.net.window.is_cuda else None,
        }, folder / "last.pt")

    def restore(self, folder: Path) -> float:
        """Goes on where the last save ended, and returns the seconds spent until then."""
        # Mapped to the CPU, or the state of the random numbers would end up on the GPU.
        saved = torch.load(folder / "last.pt", map_location="cpu", weights_only=True)
        self.net.load_state_dict(saved["live"])
        self.average.load_state_dict(saved["net"])
        self.quiz.load_state_dict(saved["quiz"])
        self.optimizer.load_state_dict(saved["optimizer"])
        self.step = saved["step"]
        for worker, states in saved["streams"].items():
            for streams, state in zip(self.streams_of(worker, LOADED_BATCH), states, strict=True):
                streams.restore(state)
        # Last, because new streams draw as well.
        torch.set_rng_state(saved["random"])
        if saved["gpu_random"] is not None:
            torch.cuda.set_rng_state(saved["gpu_random"])

        return saved["spent_s"]


def validation_examples() -> list:
    return list(make_examples(Mixer("val"), VAL_SEED, VAL_COUNTS))


def validate(net: SoundNet, examples: list) -> dict:
    """Returns the scorer's main numbers on the validation mixes, in dB, median and worst tenth."""
    summary = summarise(score_examples(Remover(net, "validation"), examples))
    judged = verdict(summary)
    found = {f"{measure}, {title}": numbers
             for measure in judged for title, numbers in judged[measure]["numbers"].items()}
    found["speech SI-SDR"] = summary.get("speech", {}).get("si_sdr_db")
    found["dropped things"] = summary.get(LOST, {}).get("level_change_db")

    left_in = {f"{title} left in": numbers["share_left_in"] if numbers else ""
               for title, numbers in judged[LIMIT_MEASURE]["numbers"].items()}
    return left_in | {f"{title} {point}": numbers[point] if numbers else ""
                      for title, numbers in found.items() for point in ("median", "worst_tenth")}


def write_log(path: Path, row: dict) -> None:
    with open(path, "a", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, row)
        if file.tell() == 0:
            writer.writeheader()
        writer.writerow(row)
    print(row, flush=True)


def fit(run: str, examples: list, hours: float, device="cuda", resume=False, make_trainer=Trainer) -> None:
    folder = RUNS / run
    trainer, spent_s = make_trainer(device), 0.0
    if resume:
        spent_s = trainer.restore(folder)
    elif (folder / "best.pt").exists():
        raise SystemExit(f"{folder} holds weights already. Take another name, or --resume")
    folder.mkdir(parents=True, exist_ok=True)

    start = time.perf_counter() - spent_s
    losses = defaultdict(list)
    for tapes, as_recorded, worker in tape_loader(LOADED_BATCH, WORKERS, seed=1 + trainer.step):
        tapes, as_recorded = (loaded.to(device, non_blocking=True) for loaded in (tapes, as_recorded))
        for streams in trainer.streams_of(worker, len(tapes)):
            share = (time.perf_counter() - start) / (hours * 3600)
            rate = rate_at(share, trainer.step, trainer.peak_rate, trainer.lowest_rate)
            for name, value in trainer.learn(streams, tapes, as_recorded, rate).items():
                losses[name].append(value)

            is_over = share >= 1
            if device == "cuda" and trainer.step % STEPS_PER_LOOK == 0:
                is_over |= the_owner_needs_the_gpu()
            if trainer.step % STEPS_PER_VAL and not is_over:
                continue
            spent_s = time.perf_counter() - start
            trainer.save(folder, spent_s)
            row = {"step": trainer.step, "minutes": round(spent_s / 60, 2), "rate": rate}
            row |= {f"loss {name}": round(float(torch.stack(values).mean()), 4) for name, values in losses.items()}
            write_log(folder / "log.csv", row | validate(trainer.average, examples))
            losses.clear()
            if is_over:
                return


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that gets the weights")
    parser.add_argument("--hours", type=float, required=True)
    parser.add_argument("--resume", action="store_true", help="go on from last.pt")
    args = parser.parse_args()

    give_way_to_the_desktop()
    examples = validation_examples()
    claim_the_gpu()
    fit(args.run, examples, args.hours, resume=args.resume)


if __name__ == "__main__":
    main()
