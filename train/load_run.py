"""Loads the newest weights of a run, whichever of the two networks they are for."""

import torch

from gpu_net import GpuNet
from net import Net, Remover, Sizes
from paths import RUNS


def load(run: str) -> Remover:
    saved = torch.load(RUNS / run / "best.pt", map_location="cpu", weights_only=True)
    # The first runs of the GPU network hold the bare weights.
    weights = saved.get("net", saved)
    net = Net(Sizes(**saved["sizes"])) if "encode.weight" in weights else GpuNet()
    net.load_state_dict(weights)

    return Remover(net.eval(), run)
