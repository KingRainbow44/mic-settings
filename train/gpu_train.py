"""Trains the network of the GPU tier on. Needs a free GPU."""

import argparse
from functools import partial

import torch

from desktop import claim_the_gpu, give_way_to_the_desktop
from gpu_net import GpuNet
from load_run import load
from train import Trainer, fit, validation_examples

# It eats dropped things more readily than the small network, so a lost sound costs double.
LOST_WEIGHT = 2


class GpuTrainer(Trainer):
    peak_rate, lowest_rate = 5e-4, 0.02
    # A whole loaded batch would not leave 3 GB of the GPU free.
    step_batch = 16

    def __init__(self, device: str, start: str):
        self.start = start
        super().__init__(device)

    def first_net(self) -> GpuNet:
        net = load(self.start).net
        if not isinstance(net, GpuNet):
            raise SystemExit(f"{self.start} holds the small network, that is no start for this one")

        net.train()
        for module in net.modules():
            # Held still, or the averaged weights would need statistics of their own.
            if isinstance(module, torch.nn.BatchNorm2d):
                module.eval()
        return net

    def losses(self, *mixed) -> tuple[dict, dict]:
        parts, past = super().losses(*mixed)
        return parts | {"lost": LOST_WEIGHT * parts["lost"]}, past


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that gets the weights")
    parser.add_argument("start", help="folder in runs/ with the weights to go on from")
    parser.add_argument("--hours", type=float, required=True)
    parser.add_argument("--resume", action="store_true", help="go on from last.pt")
    args = parser.parse_args()

    give_way_to_the_desktop()
    examples = validation_examples()
    claim_the_gpu()
    torch.backends.cudnn.benchmark = True
    fit(args.run, examples, args.hours, resume=args.resume, make_trainer=partial(GpuTrainer, start=args.start))


if __name__ == "__main__":
    main()
