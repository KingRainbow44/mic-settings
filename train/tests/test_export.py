import tempfile
import unittest
from pathlib import Path

import numpy as np
import torch

from export import GOLDEN_SWITCHES, golden_input, read_weights, write_export, write_weights
from net import FRAME_SAMPLES, Remover, Sizes
from put_in_app import (
    CRATE, FIRST_FRAMES, SMALL_OUTPUT, SMALL_SWITCHES, SMALL_WEIGHTS, WHOLE, put_in_app,
)
from tests import made_up
from tests.test_net import noise, random_net


class ExportTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def test_the_weight_file_alone_gives_the_golden_outputs_again(self):
        candidate, wav = random_net(), noise(60)
        write_export(candidate.net, wav, self.folder)
        again = read_weights(self.folder / "weights.bin")
        for name, tensor in candidate.net.state_dict().items():
            self.assertTrue(torch.equal(tensor, again.state_dict()[name]), name)

        heard = np.fromfile(self.folder / "golden_input.f32", "<f4")
        self.assertTrue(np.array_equal(heard, wav))
        for name, switches in GOLDEN_SWITCHES.items():
            golden = np.fromfile(self.folder / f"golden_{name}.f32", "<f4")
            out = Remover(again, "again").process(heard, switches)
            self.assertLess(np.abs(golden - out).max(), 1e-5, name)

    def test_the_file_starts_with_the_magic_and_twelve_sizes(self):
        write_export(random_net().net, noise(3), self.folder)
        data = (self.folder / "weights.bin").read_bytes()
        self.assertEqual(data[:8], b"MICNET01")
        self.assertEqual(np.frombuffer(data, "<u4", 12, 8).tolist(),
                         [480, 960, 481, 48, 96, 3, 16, 3, 259, 256, 2, 1016432])
        self.assertEqual(len(data), 8 + 4 * (12 + 48 + 1016432))

    def test_a_damaged_weight_file_is_refused(self):
        write_export(random_net().net, noise(3), self.folder)
        path = self.folder / "weights.bin"
        data = path.read_bytes()
        for broken in (data[:-4], data + bytes(4), b"MICNET02" + data[8:], b""):
            path.write_bytes(broken)
            with self.assertRaises(SystemExit):
                read_weights(path)

    def test_the_golden_input_holds_no_recording_of_the_owner(self):
        made_up.data()
        wav, clips = golden_input()
        self.assertEqual(len(wav) % FRAME_SAMPLES, 0)
        self.assertGreater(len(clips), 3)
        self.assertFalse([clip for clip in clips if "owner" in clip])

    def test_weights_and_golden_files_reach_the_app_together(self):
        export, crate = self.folder / "export", self.folder / "model"
        write_export(random_net().net, noise(120), export)
        small = random_net(Sizes(bands=20, low_bins=32, taps=5, blocks=8, hidden=24, layers=3))
        (crate / "tests" / "golden").mkdir(parents=True)
        write_weights(small.net, self.folder)
        (self.folder / "weights.bin").rename(crate / SMALL_WEIGHTS)
        put_in_app(export, crate)
        for name, target in WHOLE.items():
            self.assertEqual((export / name).read_bytes(), (crate / target).read_bytes(), target)
        for name, target in FIRST_FRAMES.items():
            whole, first = ((folder / file).read_bytes() for folder, file in ((export, name), (crate, target)))
            self.assertEqual(len(first) * 120, len(whole) * 100, target)
            self.assertTrue(whole.startswith(first), target)
        out = small.process(noise(120)[: 100 * FRAME_SAMPLES], SMALL_SWITCHES)
        self.assertLess(np.abs(np.fromfile(crate / SMALL_OUTPUT, "<f4") - out).max(), 1e-5)

    def test_a_half_finished_export_never_reaches_the_app(self):
        export, crate = self.folder / "export", self.folder / "model"
        write_export(random_net().net, noise(3), export)
        (export / "golden_all.f32").unlink()
        with self.assertRaises(SystemExit):
            put_in_app(export, crate)
        self.assertFalse(crate.exists())

    @unittest.skipUnless((CRATE / "tests" / "golden").exists(), "the model crate has no golden files yet")
    def test_the_app_keeps_its_files_under_the_names_we_write(self):
        kept = {path.relative_to(CRATE).as_posix() for path in (CRATE / "tests" / "golden").iterdir()}
        self.assertEqual(kept | {"weights.bin"},
                         {*WHOLE.values(), *FIRST_FRAMES.values(), SMALL_WEIGHTS, SMALL_OUTPUT})
        self.assertTrue((CRATE / "weights.bin").exists())
