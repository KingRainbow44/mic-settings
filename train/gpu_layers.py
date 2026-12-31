"""The layers of DeepFilterNet3 under their upstream names. Its licence is in LICENSE-DeepFilterNet."""

import math

import numpy as np
import torch
from torch import nn

from net import BIN_HZ, BINS

ERB_BANDS = 32
DF_BINS = 96
DF_TAPS = 5
CHANNELS = 64
EMBEDDING = CHANNELS * ERB_BANDS // 4
HIDDEN = 256


def erb_widths() -> np.ndarray:
    """Returns how many bins each band has, two at least."""

    def to_erb(hz: float) -> float:
        return 9.265 * math.log1p(hz / (24.7 * 9.265))

    step = to_erb((BINS - 1) * BIN_HZ) / ERB_BANDS
    widths, previous, borrowed = [], 0, 0
    for band in range(1, ERB_BANDS + 1):
        edge = round(24.7 * 9.265 * (math.exp(band * step / 9.265) - 1) / BIN_HZ)
        width = edge - previous - borrowed
        borrowed = max(2 - width, 0)
        widths.append(max(width, 2))
        previous = edge
    widths[-1] += BINS - sum(widths)

    return np.array(widths)


class Conv(nn.Sequential):
    """A convolution, a pointwise one when it is split in groups, batch norm and an activation."""

    def __init__(self, inputs, outputs, kernel, stride=1, transposed=False, activation=nn.ReLU):
        past = kernel[0] - 1
        groups = math.gcd(inputs, outputs)
        layer = nn.ConvTranspose2d if transposed else nn.Conv2d
        extra = {"output_padding": (0, kernel[1] // 2)} if transposed else {}
        layers = [layer(inputs, outputs, kernel, (1, stride), (0, kernel[1] // 2),
                        groups=groups, bias=False, **extra)]
        # Upstream numbers its layers after the padding, so we keep the empty slot.
        if past:
            layers.insert(0, nn.Identity())
        if groups > 1 and max(kernel) > 1:
            layers.append(nn.Conv2d(outputs, outputs, 1, bias=False))
        super().__init__(*layers, nn.BatchNorm2d(outputs), activation())
        self.past = past


class GroupedLinear(nn.Module):
    def __init__(self, inputs: int, outputs: int, groups: int):
        super().__init__()
        self.groups = groups
        self.weight = nn.Parameter(torch.zeros(groups, inputs // groups, outputs // groups))

    def forward(self, x):
        return torch.einsum("btgi,gih->btgh", x.unflatten(-1, (self.groups, -1)), self.weight).flatten(2)


class SqueezedGru(nn.Module):
    def __init__(self, layers: int, outputs: int | None, groups_in: int = 16):
        super().__init__()
        self.linear_in = nn.Sequential(GroupedLinear(EMBEDDING, HIDDEN, groups_in), nn.ReLU())
        self.gru = nn.GRU(HIDDEN, HIDDEN, layers, batch_first=True)
        self.linear_out = nn.Identity()
        if outputs:
            self.linear_out = nn.Sequential(GroupedLinear(HIDDEN, outputs, 16), nn.ReLU())

    def forward(self, x, state):
        x, state = self.gru(self.linear_in(x), state)
        return self.linear_out(x), state


class Encoder(nn.Module):
    def __init__(self):
        super().__init__()
        self.erb_conv0 = Conv(1, CHANNELS, (3, 3))
        self.erb_conv1 = Conv(CHANNELS, CHANNELS, (1, 3), 2)
        self.erb_conv2 = Conv(CHANNELS, CHANNELS, (1, 3), 2)
        self.erb_conv3 = Conv(CHANNELS, CHANNELS, (1, 3))
        self.df_conv0 = Conv(2, CHANNELS, (3, 3))
        self.df_conv1 = Conv(CHANNELS, CHANNELS, (1, 3), 2)
        self.df_fc_emb = nn.Sequential(GroupedLinear(CHANNELS * DF_BINS // 2, EMBEDDING, 32), nn.ReLU())
        self.emb_gru = SqueezedGru(1, EMBEDDING)


class ErbDecoder(nn.Module):
    def __init__(self):
        super().__init__()
        self.emb_gru = SqueezedGru(2, EMBEDDING)
        self.conv3p = Conv(CHANNELS, CHANNELS, (1, 1))
        self.convt3 = Conv(CHANNELS, CHANNELS, (1, 3))
        self.conv2p = Conv(CHANNELS, CHANNELS, (1, 1))
        self.convt2 = Conv(CHANNELS, CHANNELS, (1, 3), 2, transposed=True)
        self.conv1p = Conv(CHANNELS, CHANNELS, (1, 1))
        self.convt1 = Conv(CHANNELS, CHANNELS, (1, 3), 2, transposed=True)
        self.conv0p = Conv(CHANNELS, CHANNELS, (1, 1))
        self.conv0_out = Conv(CHANNELS, 1, (1, 3), activation=nn.Sigmoid)


class DfDecoder(nn.Module):
    def __init__(self):
        super().__init__()
        self.df_convp = Conv(CHANNELS, DF_TAPS * 2, (5, 1))
        self.df_gru = SqueezedGru(2, None, 8)
        self.df_skip = GroupedLinear(EMBEDDING, HIDDEN, 16)
        self.df_out = nn.Sequential(GroupedLinear(HIDDEN, DF_BINS * DF_TAPS * 2, 16), nn.Tanh())
        self.df_fc_a = nn.Sequential(nn.Linear(HIDDEN, 1), nn.Sigmoid())
