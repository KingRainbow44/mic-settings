import io
import unittest
import zipfile
from functools import partial
from unittest import mock

import torch

import gpu_start
import train
from gpu_net import GpuNet
from gpu_start import CHECKPOINT, SpectralLoss, adapted, late, random_switches, read_published
from gpu_train import LOST_WEIGHT, GpuTrainer
from load_run import load
from losses import all_losses
from mix import Mixer, make_examples
from net import FRAME_SAMPLES
from paths import RUNS
from tests import made_up
from tests.test_gpu_net import random_gpu_net
from tests.test_net import noise
from tests.test_train import assert_two_steps_end_where_one_long_step_does
from training_mixes import SPEECH, Streams

ALMOST_NO_HOURS = 1e-9
NOT_IN_THE_FILE = "switch_"


def mixed_once(stems, generator=None) -> tuple:
    count = len(stems)
    return Streams(count, count, generator=generator).advance(stems, torch.zeros(count, 5, dtype=torch.bool))


def published() -> dict:
    """Returns made-up weights under the published names, the ones we leave out as well."""
    weights = {name: value for name, value in random_gpu_net().net.state_dict().items()
               if not name.startswith(NOT_IN_THE_FILE)}
    return weights | {"erb_fb": torch.zeros(1), "mask.erb_inv_fb": torch.zeros(1),
                      "enc.lsnr_fc.0.weight": torch.zeros(1), "enc.lsnr_fc.0.bias": torch.zeros(1)}


class AdaptedTest(unittest.TestCase):
    def test_the_switches_say_nothing_before_training(self):
        net, wav = adapted(published()).eval(), torch.from_numpy(noise(30))[None]
        with torch.inference_mode():
            outs = [net(wav, torch.tensor([on])) for on in ((1.0, 1.0, 1.0), (0.0, 1.0, 0.0))]
        self.assertTrue(torch.equal(*outs))

    def test_the_tap_of_the_answered_frame_becomes_the_newest(self):
        weights = published()
        before, after = (table["df_dec.df_out.0.weight"].unflatten(2, (-1, 5, 2))
                         for table in (weights, adapted(weights).state_dict()))
        self.assertTrue(torch.equal(after[..., 4, :], before[..., 2, :]))
        self.assertTrue(torch.equal(after[..., 2, :], before[..., 0, :]))

    def test_other_weights_are_refused(self):
        weights = published()
        for wrong in (weights | {"another.weight": torch.zeros(1)},
                      {name: value for name, value in weights.items() if "df_fc_a" not in name}):
            with self.assertRaises(SystemExit):
                adapted(wrong)

    def test_the_weights_come_out_of_the_zip(self):
        file, archive = io.BytesIO(), io.BytesIO()
        torch.save({"one": torch.ones(2)}, file)
        with zipfile.ZipFile(archive, "w") as packed:
            packed.writestr(CHECKPOINT, file.getvalue())
        self.assertEqual(read_published(archive)["one"].tolist(), [1, 1])


class StartTest(unittest.TestCase):
    def test_the_target_costs_nothing_and_the_mix_costs(self):
        stems = torch.randn(2, 5, 48000, generator=torch.Generator().manual_seed(0)) * 0.02
        target, loss_of = late(stems[:, :2].sum(1)), SpectralLoss()
        self.assertEqual(loss_of(target, target).tolist(), [0, 0])
        self.assertGreater(loss_of(late(stems.sum(1)), target).min(), 1)

    def test_some_switch_is_always_on(self):
        switches = random_switches(500, "cpu", torch.Generator().manual_seed(0))
        self.assertTrue(switches.any(1).all())
        self.assertEqual({tuple(row) for row in switches.tolist()}, {
            (a, b, c) for a in (0, 1) for b in (0, 1) for c in (0, 1)} - {(0, 0, 0)})

    def test_a_first_run_makes_weights_the_second_can_start_from(self):
        made_up.data()
        with mock.patch.multiple(gpu_start, BATCH=2, WORKERS=0, HELD_OUT_MIXES=2, SECONDS=1):
            gpu_start.fit("first", published(), ALMOST_NO_HOURS, device="cpu")
            with self.assertRaises(SystemExit):
                gpu_start.fit("first", published(), ALMOST_NO_HOURS, device="cpu")
        weights = load("first").net.state_dict()
        self.assertFalse(torch.equal(weights["switch_enc.weight"], torch.zeros_like(weights["switch_enc.weight"])))
        self.assertTrue((RUNS / "first" / "log.csv").exists())


class GpuTrainerTest(unittest.TestCase):
    def write_start(self) -> None:
        (RUNS / "start").mkdir(parents=True, exist_ok=True)
        torch.save(random_gpu_net().net.state_dict(), RUNS / "start" / "best.pt")

    def test_every_weight_gets_a_finite_gradient(self):
        generator, net = torch.Generator().manual_seed(0), random_gpu_net().net
        stems = torch.randn(4, 5, 48000, generator=generator) * 0.02
        stems[:, SPEECH, 16000:32000] *= 1e-3
        quiz = torch.nn.Linear(net.sizes.hidden, net.sizes.bands * 5)
        sum(all_losses(net, quiz, *mixed_once(stems, generator))[0].values()).backward()
        for name, value in [*net.named_parameters(), *quiz.named_parameters()]:
            self.assertTrue(value.grad is not None and torch.isfinite(value.grad).all(), name)

    def test_a_lost_sound_costs_double(self):
        self.write_start()
        trainer = GpuTrainer("cpu", start="start")
        trainer.net.drop.p = 0
        mixed = mixed_once(torch.randn(2, 5, 48000, generator=torch.Generator().manual_seed(0)) * 0.02)
        plain = all_losses(trainer.net, trainer.quiz, *mixed)[0]["lost"]
        self.assertEqual(LOST_WEIGHT, 2)
        self.assertAlmostEqual(float(trainer.losses(*mixed, None)[0]["lost"]), 2 * float(plain), 5)

    def test_the_trainer_goes_on_from_the_step_before(self):
        self.write_start()
        assert_two_steps_end_where_one_long_step_does(self, GpuTrainer("cpu", start="start"))

    def test_a_loaded_batch_is_cut_into_steps_that_fit_the_gpu(self):
        self.write_start()
        trainer = GpuTrainer("cpu", start="start")
        tapes, untouched = torch.zeros(32, 5, 4 * FRAME_SAMPLES), torch.zeros(32, 5, dtype=torch.bool)
        sizes = [len(streams.advance(tapes, untouched)[0]) for streams in trainer.streams_of(0, 32)]
        self.assertEqual(sizes, [16] * 8)
        self.assertIs(trainer.streams_of(0, 32)[3], trainer.streams_of(0, 32)[3])
        self.assertIsNot(trainer.streams_of(0, 32)[3], trainer.streams_of(1, 32)[3])

    def test_a_run_goes_on_from_the_start_and_holds_the_batch_norms(self):
        made_up.data()
        self.write_start()
        examples = list(make_examples(Mixer("val"), 99, {"keyboard_under_speech": 1, "everything": 1}))
        make_trainer = partial(GpuTrainer, start="start")
        with mock.patch.multiple(train, LOADED_BATCH=4, WORKERS=1):
            train.fit("gpu_made_up", examples, ALMOST_NO_HOURS, device="cpu", make_trainer=make_trainer)
            train.fit("gpu_made_up", examples, ALMOST_NO_HOURS, "cpu", resume=True, make_trainer=make_trainer)

        self.assertEqual(torch.load(RUNS / "gpu_made_up" / "last.pt", weights_only=True)["step"], 2)
        first, later = (load(run).net for run in ("start", "gpu_made_up"))
        self.assertIsInstance(later, GpuNet)
        self.assertFalse(torch.equal(first.switch_enc.weight, later.switch_enc.weight))
        self.assertLess((first.switch_enc.weight - later.switch_enc.weight).abs().max(), 0.01)
        for before, after in zip(first.buffers(), later.buffers(), strict=True):
            self.assertTrue(torch.equal(before, after))

    def test_the_small_network_is_no_start(self):
        train.save({"net": train.Net().state_dict(), "sizes": vars(train.Net().sizes)},
                   made_folder("small") / "best.pt")
        with self.assertRaises(SystemExit):
            GpuTrainer("cpu", start="small")


def made_folder(run: str):
    (RUNS / run).mkdir(parents=True, exist_ok=True)
    return RUNS / run
