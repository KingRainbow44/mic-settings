import re
import tempfile
import unittest
from pathlib import Path

import numpy as np
import onnxruntime
import torch

from classes import REMOVE
from export import GOLDEN_SWITCHES, golden_input, write_gpu_export
from gpu_layers import ERB_BANDS, GroupedLinear, erb_widths
from gpu_net import SMOOTHED_FRAMES, STATE, GpuNet, smooth
from gpu_timing import Runner, start_session
from net import BINS, FRAME_SAMPLES, Remover
from put_in_app import GPU_CRATE, GPU_WHOLE, put_in_gpu_crate
from tests import made_up
from tests.test_net import SWITCHES, assert_it_goes_on, noise

NETWORK_RS = Path(__file__).parents[2] / "src/mic-settings/src/gpu_helper/network.rs"


def random_gpu_net() -> Remover:
    torch.manual_seed(0)
    net = GpuNet().eval()
    for layer in net.modules():
        if isinstance(layer, GroupedLinear):
            torch.nn.init.normal_(layer.weight, std=0.1)
    return Remover(net, "random")


def open_step(folder: Path) -> Runner:
    session = start_session(onnxruntime, folder / "step.onnx", "CPUExecutionProvider", {})
    return Runner(onnxruntime, session, "cpu")


class GpuNetTest(unittest.TestCase):
    def test_a_change_in_a_future_frame_changes_nothing_before_it(self):
        candidate, wav = random_gpu_net(), noise(120)
        for frame in (1, 40, 119):
            cut = frame * FRAME_SAMPLES
            other = wav.copy()
            other[cut:] += np.random.default_rng(1).normal(0, 0.1, len(wav) - cut).astype(np.float32)
            before, after = (candidate.process(part, SWITCHES[0]) for part in (wav, other))
            self.assertLess(np.abs(before[:cut] - after[:cut]).max(), 1e-6, frame)
            self.assertGreater(np.abs(before[cut:] - after[cut:]).max(), 1e-3, frame)

    def test_streaming_equals_the_whole_clip(self):
        candidate, wav = random_gpu_net(), noise(120)
        for switches in SWITCHES:
            push = candidate.stream(switches)
            pushed = np.concatenate([push(frame) for frame in wav.reshape(-1, FRAME_SAMPLES)])
            self.assertLess(np.abs(candidate.process(wav, switches) - pushed).max(), 1e-5, switches)

    def test_a_sound_goes_on_where_its_history_ended(self):
        assert_it_goes_on(self, random_gpu_net())

    def test_a_long_digital_silence_breaks_nothing(self):
        candidate = random_gpu_net()
        state = candidate.listen(np.zeros(4000 * FRAME_SAMPLES, np.float32), (True, True, True))
        self.assertTrue(np.isfinite(candidate.process(noise(50), (True, True, True), state)).all())

    def test_every_switch_changes_the_sound(self):
        candidate, wav = random_gpu_net(), noise(50)
        all_on = candidate.process(wav, (True, True, True))
        for switches in ((False, True, True), (True, False, True), (True, True, False)):
            self.assertGreater(np.abs(all_on - candidate.process(wav, switches)).max(), 1e-4, switches)

    def test_every_switch_off_gives_the_delayed_input(self):
        candidate, wav = random_gpu_net(), noise(50)
        out = candidate.process(wav, (False, False, False))
        self.assertLess(np.abs(out[FRAME_SAMPLES:] - wav[:-FRAME_SAMPLES]).max(), 1e-6)

    def test_what_stays_of_all_stems_adds_up_to_the_output(self):
        candidate, wav = random_gpu_net(), noise(50)
        stem = wav[::-1].copy()
        parts = [candidate.leftover(wav + stem, part, SWITCHES[0]) for part in (wav, stem)]
        self.assertLess(np.abs(sum(parts) - candidate.process(wav + stem, SWITCHES[0])).max(), 1e-5)

    def test_a_level_is_smoothed_as_a_loop_would_do_it(self):
        x = torch.randn(1, 2 * SMOOTHED_FRAMES + 7, 3, generator=torch.Generator().manual_seed(0))
        value, looped = torch.full((1, 3), -60.0), []
        for frame in x[0]:
            value = 0.99 * value + 0.01 * frame
            looped.append(value)
        self.assertLess((smooth(x, torch.full((1, 3), -60.0)) - torch.stack(looped, 1)).abs().max(), 1e-4)

    def test_the_bands_cover_every_bin_once(self):
        widths = erb_widths()
        self.assertEqual((len(widths), widths.sum()), (ERB_BANDS, BINS))
        self.assertGreaterEqual(widths.min(), 2)

    @unittest.skipUnless(NETWORK_RS.exists(), "the program has no GPU helper yet")
    def test_the_helper_feeds_its_switches_in_the_order_we_train_them(self):
        body = NETWORK_RS.read_text(encoding="utf-8")
        self.assertEqual(tuple(re.findall(r"controls\.remove_(\w+)", body)[:3]), REMOVE)


class GpuExportTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def test_the_onnx_step_gives_the_golden_outputs(self):
        made_up.data()
        wav = golden_input()[0]
        write_gpu_export(random_gpu_net().net, wav, self.folder)
        runner = open_step(self.folder)
        self.assertTrue(np.array_equal(np.fromfile(self.folder / "golden_input.f32", "<f4"), wav))
        for name, switches in GOLDEN_SWITCHES.items():
            golden = np.fromfile(self.folder / f"golden_{name}.f32", "<f4")
            out = runner.clean(wav, switches)
            self.assertLess(np.abs(golden - out).max(), 1e-5, name)
            self.assertGreater(np.abs(golden[FRAME_SAMPLES:] - wav[:-FRAME_SAMPLES]).max(), 1e-2, name)

    def test_the_onnx_step_takes_and_gives_what_the_app_binds(self):
        write_gpu_export(random_gpu_net().net, noise(3), self.folder)
        session = open_step(self.folder).session
        taken = {value.name: tuple(value.shape) for value in session.get_inputs()}
        given = {value.name: tuple(value.shape) for value in session.get_outputs()}
        sound = (1, FRAME_SAMPLES)
        self.assertEqual(list(taken.items()), [("samples", sound), ("switches", (1, 3)), *STATE.items()])
        self.assertEqual(given, {"cleaned": sound} | {f"{name}_next": shape for name, shape in STATE.items()})

    def test_the_step_and_its_golden_outputs_reach_the_app_together(self):
        export, crate = self.folder / "export", self.folder / "gpu"
        write_gpu_export(random_gpu_net().net, noise(3), export)
        put_in_gpu_crate(export, crate, export / "golden_input.f32")
        for name, target in GPU_WHOLE.items():
            self.assertEqual((export / name).read_bytes(), (crate / target).read_bytes(), target)

    def test_an_export_the_app_can_not_check_never_reaches_it(self):
        export, crate, heard = self.folder / "export", self.folder / "gpu", self.folder / "input.f32"
        write_gpu_export(random_gpu_net().net, noise(3), export)
        noise(4).tofile(heard)
        with self.assertRaises(SystemExit):
            put_in_gpu_crate(export, crate, heard)
        (export / "golden_all.f32").unlink()
        with self.assertRaises(SystemExit):
            put_in_gpu_crate(export, crate, export / "golden_input.f32")
        self.assertFalse(crate.exists())

    @unittest.skipUnless((GPU_CRATE / "tests" / "golden").exists(), "the GPU crate has no golden files yet")
    def test_the_app_keeps_its_files_under_the_names_we_write(self):
        kept = {path.relative_to(GPU_CRATE).as_posix()
                for folder in ("net", "tests/golden") for path in (GPU_CRATE / folder).iterdir()}
        self.assertEqual(kept, set(GPU_WHOLE.values()))
