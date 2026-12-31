import unittest

import numpy as np
import torch

from net import BINS, FRAME_SAMPLES, Net, Remover, Sizes, band_centres, band_spread

SWITCHES = ((True, True, True), (True, False, False), (False, False, False))


def random_net(sizes: Sizes = Sizes()) -> Remover:
    torch.manual_seed(0)
    net = Net(sizes).eval()
    # A fresh network has an empty filter, which would hide mistakes.
    torch.nn.init.normal_(net.filter.weight, std=0.02)
    return Remover(net, "random")


def noise(frames: int) -> np.ndarray:
    wav = np.random.default_rng(0).normal(0, 0.05, frames * FRAME_SAMPLES).astype(np.float32)
    wav[frames // 3 * FRAME_SAMPLES : frames // 2 * FRAME_SAMPLES] = 0
    return wav


def assert_it_goes_on(test, candidate: Remover) -> None:
    """The scorer hears the history once, the app hears all of it in one go."""
    wav = noise(120)
    candidate.samples_per_step = 17 * FRAME_SAMPLES
    for switches in SWITCHES:
        whole = candidate.process(wav, switches)
        for frames in (1, 50):
            cut = frames * FRAME_SAMPLES
            state = candidate.listen(wav[:cut], switches)
            test.assertLess(np.abs(candidate.process(wav[cut:], switches, state) - whole[cut:]).max(), 1e-5)
            if any(switches):
                test.assertGreater(np.abs(candidate.process(wav[cut:], switches) - whole[cut:]).max(), 2e-5)
                # The clicks are read from this one. Its first frames lack what the filter looks back on.
                left = candidate.leftover(wav[cut:], wav[cut:], switches, state)
                test.assertLess(np.abs(left - whole[cut:])[8 * FRAME_SAMPLES :].max(), 1e-5)


class NetTest(unittest.TestCase):
    def test_the_bands_cover_every_bin_once(self):
        centres = band_centres(48)
        self.assertEqual((len(centres), centres[0], centres[-1]), (48, 0, BINS - 1))
        self.assertTrue((np.diff(centres) >= 2).all())
        self.assertTrue(np.allclose(band_spread(centres).sum(1), 1))

    def test_a_change_in_a_future_frame_changes_nothing_before_it(self):
        candidate, wav = random_net(), noise(120)
        for frame in (1, 40, 119):
            cut = frame * FRAME_SAMPLES
            other = wav.copy()
            other[cut:] += np.random.default_rng(1).normal(0, 0.1, len(wav) - cut).astype(np.float32)
            before, after = (candidate.process(part, SWITCHES[0]) for part in (wav, other))
            self.assertLess(np.abs(before[:cut] - after[:cut]).max(), 1e-6, frame)
            self.assertGreater(np.abs(before[cut:] - after[cut:]).max(), 1e-3, frame)

    def test_streaming_equals_the_whole_clip(self):
        for sizes in (Sizes(), Sizes(bands=40, low_bins=32, taps=5, blocks=8, hidden=24, layers=3)):
            candidate, wav = random_net(sizes), noise(120)
            for switches in SWITCHES:
                push = candidate.stream(switches)
                pushed = np.concatenate([push(frame) for frame in wav.reshape(-1, FRAME_SAMPLES)])
                self.assertLess(np.abs(candidate.process(wav, switches) - pushed).max(), 1e-5)

    def test_a_sound_goes_on_where_its_history_ended(self):
        for sizes in (Sizes(), Sizes(bands=40, low_bins=32, taps=5, blocks=8, hidden=24, layers=3)):
            assert_it_goes_on(self, random_net(sizes))

    def test_every_switch_off_gives_the_delayed_input(self):
        candidate, wav = random_net(), noise(50)
        out = candidate.process(wav, (False, False, False))
        late = candidate.delay_samples
        self.assertLess(np.abs(out[late:] - wav[:-late]).max(), 1e-6)

    def test_a_clip_of_any_length_keeps_its_length(self):
        self.assertEqual(random_net().process(noise(3)[:1234], SWITCHES[0]).shape, (1234,))

    def test_what_stays_of_all_stems_adds_up_to_the_output(self):
        candidate, wav = random_net(), noise(50)
        stem = wav[::-1].copy()
        parts = [candidate.leftover(wav + stem, part, SWITCHES[0]) for part in (wav, stem)]
        self.assertLess(np.abs(sum(parts) - candidate.process(wav + stem, SWITCHES[0])).max(), 1e-5)
