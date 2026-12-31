import csv
import shutil
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import numpy as np
import torch

import train
import training_mixes
from load_run import load
from losses import all_losses, click_losses, lost_loss
from mix import STEMS, Mixer, make_examples, target_of
from net import FRAME_SAMPLES, Net
from paths import DATA, RUNS
from score import find_words
from tests import made_up
from tests.test_gpu_net import random_gpu_net
from tests.test_net import random_net
from training_mixes import (
    HISS, KEEP, KEYBOARD, MOUSE, RATE_HZ, SPEECH, STEP_S, Streams, Tapes, find_pauses, forget, frame_energy,
    VariedMixer, land_together, louder_rooms, made_up_mouse, move_onto, owner_slots, play, quiet_floor,
)

ALMOST_NO_HOURS = 1e-9
UNTOUCHED = torch.zeros(8, 5, dtype=torch.bool)


def talk(batch: int) -> torch.Tensor:
    wavs = [made_up.talk(np.random.default_rng(seed), 1) for seed in range(batch)]
    return torch.from_numpy(np.stack(wavs))


def assert_two_steps_end_where_one_long_step_does(test, trainer: train.Trainer) -> None:
    trainer.net.drop.p = 0
    streams, seen = Streams(2, 2, generator=torch.Generator().manual_seed(0)), []
    advance = streams.advance
    streams.advance = lambda *loaded: seen.append(advance(*loaded)) or seen[-1]
    for tapes in (talk(10).unflatten(0, (2, 5)) * 0.1).split(3 * FRAME_SAMPLES, -1)[:2]:
        trainer.learn(streams, tapes, UNTOUCHED[:2], rate=0.0)
        streams.life_left[:], streams.scene_left[:] = 9, 9

    (first, first_target, switches), (last, last_target, _) = seen
    whole = torch.cat([first, last], -1), torch.cat([first_target, last_target], -1)
    expected, alone = (all_losses(trainer.net, trainer.quiz, *sound, switches)[1]["memory"]
                       for sound in (whole, (last, last_target)))
    memory = streams.past["memory"]
    test.assertLess(max((value - expected[name]).abs().max() for name, value in memory.items()), 1e-4)
    test.assertGreater(max((value - alone[name]).abs().max() for name, value in memory.items()), 1e-2)


class MixesTest(unittest.TestCase):
    def test_a_pause_is_what_the_scorer_calls_one(self):
        speech = talk(4)
        for ours, wav in zip(find_pauses(speech), speech, strict=True):
            self.assertTrue(np.array_equal(ours.numpy() == 0, find_words(wav.numpy())))
        self.assertTrue(find_pauses(torch.zeros(1, 4800)).all())

    def test_only_the_chosen_clicks_move_into_the_pause(self):
        speech = talk(4)
        click = torch.zeros_like(speech)
        click[:, 100:400] = 0.1
        pauses, chosen = find_pauses(speech), torch.tensor([True, False, True, False])
        moved = move_onto(click, pauses, chosen)
        self.assertEqual(((frame_energy(moved) * pauses).sum(-1) > 0).tolist(), chosen.tolist())
        self.assertTrue(torch.allclose(moved.square().sum(-1), click.square().sum(-1)))

    def test_two_clicks_land_together(self):
        first, second = np.zeros((2, 48000), np.float32)
        first[9600:9800], second[30000:30200] = 0.1, 0.2
        self.assertGreater(land_together(first, second)[9600:9800].min(), 0.1)

    def test_a_made_up_mouse_is_short_clicks_on_silence(self):
        for seed in range(20):
            wav = made_up_mouse(np.random.default_rng(seed), 192000)
            levels = np.sqrt((wav.reshape(-1, 480) ** 2).mean(1))
            self.assertTrue(np.isfinite(wav).all() and np.abs(wav).max() > 0.1, seed)
            self.assertLess(np.median(levels), 0.01 * levels.max(), seed)

    def test_a_quieter_floor_leaves_the_click_alone(self):
        wav = np.random.default_rng(0).normal(0, 1e-3, 48000).astype(np.float32)
        wav[24000:24100] = 0.5
        outs = [quiet_floor(np.random.default_rng(seed), wav) for seed in range(9)]
        quietest = min(outs, key=lambda out: np.abs(out[:9600]).max())
        self.assertTrue(np.allclose(quietest[24000:24100], 0.5))
        self.assertLess(np.abs(quietest[:9600]).max(), 0.4 * np.abs(wav[:9600]).max())

    def test_the_target_is_the_mix_without_the_switched_on_classes(self):
        generator = torch.Generator().manual_seed(0)
        streams = Streams(8, 8, generator=generator)
        for _ in range(3):
            stems, target, switches = streams.advance(torch.randn(8, 5, 48000, generator=generator) * 0.02, UNTOUCHED)
        removed = (stems[:, 2:] * switches[..., None]).sum(1)
        self.assertLess((stems.sum(1) - removed - target).abs().max(), 1e-6)
        self.assertTrue(np.allclose(target_of(stems.numpy(), switches.numpy()), target.numpy()))


class StreamsTest(unittest.TestCase):
    def test_no_sound_jumps_between_two_steps_of_a_stream(self):
        streams = Streams(8, 8, generator=torch.Generator().manual_seed(0))
        slow = 0.1 * torch.sin(torch.arange(400 * 1920) / 5000).expand(8, 5, -1)
        last, joined = None, 0
        for tapes in slow.split(1920, -1):
            is_fresh = streams.life_left == 0
            stems, *_ = streams.advance(tapes, UNTOUCHED)
            # The clicks and the sounds to keep are turned round inside their step.
            stems = stems[:, [SPEECH, HISS]]
            self.assertLess(stems.diff(dim=-1).abs().max(), 2e-3)
            if last is not None:
                jumps = (stems[..., 0] - last).abs().amax(-1)
                self.assertLess((jumps * ~is_fresh).max(), 2e-3)
                joined += int((~is_fresh).sum())
            last = stems[..., -1]
        self.assertGreater(joined, 2500)

    def test_what_a_step_starts_from_is_anything_from_nothing_to_minutes(self):
        count, steps = 256, 600
        streams = Streams(count, count, generator=torch.Generator().manual_seed(0))
        tapes, untouched = torch.full((count, 5, 960), 0.01), torch.arange(count)[:, None].expand(-1, 5) < count // 3
        ages, quiet, his_room = torch.zeros(3, count)
        seen = dict.fromkeys(("fresh", "minutes", "after quiet", "after his room", "after minutes of his room"), 0)
        settings = set()
        for _ in range(steps):
            is_fresh = streams.life_left == 0
            _, _, switches = streams.advance(tapes, untouched)
            has_clicks = streams.is_in[:, [KEYBOARD, MOUSE]].any(1)
            is_his = torch.gather(untouched, 0, streams.order) & (streams.is_in > 0)
            has_his_clicks = is_his[:, [KEYBOARD, MOUSE]].any(1)
            ages, quiet, his_room = (torch.where(is_fresh, 0, steps) for steps in (ages + 1, quiet, his_room))
            seen["fresh"] += int(is_fresh.sum())
            seen["minutes"] += int((ages * STEP_S >= 120).sum())
            seen["after quiet"] += int((has_clicks & (quiet * STEP_S >= 30)).sum())
            seen["after his room"] += int((has_his_clicks & (his_room * STEP_S >= 30)).sum())
            seen["after minutes of his room"] += int((has_his_clicks & (his_room * STEP_S >= 120)).sum())
            quiet = torch.where(streams.is_in[:, :HISS].any(1), 0, quiet + 1)
            his_room = torch.where(is_his[:, HISS] & (quiet > 0), his_room + 1, 0)
            settings |= {tuple(row) for row in switches.tolist()}

        shares = {title: number / count / steps for title, number in seen.items()}
        self.assertTrue(0.02 < shares["fresh"] < 0.06, shares)
        self.assertGreater(shares["minutes"], 0.3, shares)
        self.assertGreater(shares["after quiet"], 0.01, shares)
        # He hears every click that stays after his own quiet room, so this must not get rare again.
        self.assertGreater(shares["after his room"], 0.003, shares)
        self.assertGreater(shares["after minutes of his room"], 0.0004, shares)
        self.assertEqual(len(settings), 8)

    def test_the_owner_s_takes_meet_in_the_same_streams(self):
        for count in (16, 32):
            is_his = Streams(count, 32, generator=torch.Generator().manual_seed(0)).order < owner_slots(32)
            self.assertTrue(torch.equal(is_his.any(1), is_his.all(1)))
            self.assertTrue(0.3 < is_his.float().mean() < 0.4)

    def test_a_take_as_recorded_keeps_its_level(self):
        streams = Streams(8, 8, generator=torch.Generator().manual_seed(0))
        tapes = torch.full((8, 5, 960), 0.01)
        for _ in range(20):
            streams.advance(tapes, ~UNTOUCHED)
            self.assertTrue(torch.equal(streams.gains.abs(), streams.is_in))
        streams.advance(tapes, UNTOUCHED)
        self.assertGreater((streams.gains.abs() - streams.is_in).abs().max(), 0.1)

    def test_under_every_sound_in_his_streams_lies_his_room_once(self):
        count = 64
        streams = Streams(count, count, generator=torch.Generator().manual_seed(0))
        tapes, untouched = torch.full((count, 5, 960), 0.01), torch.arange(count)[:, None].expand(-1, 5) < count // 3
        has_room, silent = {True: [], False: []}, 0
        for _ in range(100):
            streams.advance(tapes, untouched)
            has_sound = streams.is_in[:, :HISS].any(1)
            is_his = torch.gather(untouched, 0, streams.order)[:, HISS]
            for his in has_room:
                has_room[his].append(streams.is_in[has_sound & (is_his == his), HISS])
            silent += int((is_his & ~streams.is_in.any(1)).sum())
        self.assertTrue(torch.cat(has_room[True]).all())
        self.assertTrue(0.2 < torch.cat(has_room[False]).mean() < 0.4)
        self.assertGreater(silent, 0)

    def test_without_a_take_of_his_room_the_streams_do_not_ask_for_one(self):
        streams = Streams(64, 64, generator=torch.Generator().manual_seed(0))
        untouched = torch.ones(64, 5, dtype=torch.bool)
        untouched[:, HISS] = False
        streams.advance(torch.full((64, 5, 960), 0.01), untouched)
        self.assertLess(streams.is_in[:, HISS].mean(), 0.7)

    def test_the_target_holds_his_room_only_with_hiss_off_and_then_steadily(self):
        made_up.data()
        mixer, streams = VariedMixer("train", ("owner",)), Streams(16, 16)
        self.assertEqual(mixer.as_recorded_odds, 1)
        # Half as loud, so no peak turns a mix down.
        with mock.patch.object(training_mixes, "ODDS", (1,) * len(STEMS)):
            tapes = 0.5 * torch.from_numpy(np.stack([
                [next(play(mixer, np.random.default_rng(slot), kind))[0] for kind in range(len(STEMS))]
                for slot in range(16)]))
        room_db, seen = 10 * tapes[:, HISS].square().mean().log10(), {0: [], 1: []}
        for seed in range(20):
            streams.generator = torch.Generator().manual_seed(seed)
            streams.start_over()
            stems, target, switches = streams.advance(tapes, torch.ones(16, 5, dtype=torch.bool))
            kept = target_of(stems[:, :HISS], switches[:, :2])
            levels, kept_levels = (10 * torch.log10(frame_energy(wav) / FRAME_SAMPLES + 1e-12)
                                   for wav in (target, kept))
            for stream in streams.is_in[:, SPEECH].nonzero()[:, 0].tolist():
                is_pause = kept_levels[stream] < kept_levels[stream].quantile(0.1)
                seen[int(switches[stream, 2])].append(levels[stream, is_pause])

        with_hiss_off, with_hiss_on = (torch.cat(found) for found in seen.values())
        # His made-up takes hold a room of -92 dBFS here, before it is taken out.
        self.assertLess(with_hiss_on.median(), -100)
        self.assertLess((with_hiss_off - room_db).abs().max(), 2.5)

    def test_the_level_and_the_sound_come_from_the_same_take(self):
        streams = Streams(8, 8, generator=torch.Generator().manual_seed(0))
        numbers = torch.arange(1, 9)
        untouched = (numbers % 2 == 0)[:, None].expand(8, 5)
        stems, *_ = streams.advance(0.001 * numbers[:, None, None].expand(8, 5, 960), untouched)
        is_in = streams.is_in > 0
        heard = (1000 * stems[..., 0] / streams.gains)[is_in].round().long()
        self.assertEqual((streams.gains[is_in].abs() == 1).tolist(), (heard % 2 == 0).tolist())
        self.assertEqual(set(heard.tolist()), set(numbers.tolist()))

    def test_only_a_stream_that_begins_loses_its_past(self):
        streams, tapes = Streams(2, 2), torch.full((2, 5, 960), 0.01)
        streams.advance(tapes, UNTOUCHED[:2])
        streams.life_left = torch.tensor([0, 5])
        streams.past = {"input": torch.ones(2, 5, 480), "memory": {"0_gru": torch.ones(1, 2, 3)}}
        streams.advance(tapes, UNTOUCHED[:2])
        self.assertEqual(streams.past["input"][:, 0, 0].tolist(), [0, 1])
        self.assertEqual(streams.past["memory"]["0_gru"][0, :, 0].tolist(), [0, 1])

    def test_a_fresh_stream_forgets_and_the_others_do_not(self):
        for candidate in (random_net(), random_gpu_net()):
            _, state = candidate.net.go_on(talk(2), torch.ones(2, 3), {})
            forgot = forget(state, torch.tensor([True, False]))
            later = talk(4)[2:]
            out, fresh, went_on = (candidate.net.go_on(later, torch.ones(2, 3), start)[0]
                                   for start in (forgot, {}, state))
            self.assertLess((out[0] - fresh[0]).abs().max(), 1e-6)
            self.assertLess((out[1] - went_on[1]).abs().max(), 1e-6)
            self.assertGreater((out[1] - fresh[1]).abs().max(), 1e-4)
            # The GPU refuses anything else, and no test runs there.
            self.assertTrue(all(value.is_contiguous() for value in forgot["memory"].values()))

    def test_the_pieces_of_a_recording_are_one_sound(self):
        made_up.data()
        mixer = mock.Mock()
        mixer.take = lambda rng, name, samples, *_: (np.arange(1, samples + 1, dtype=np.float32), np.ones(samples))
        for kind in range(len(STEMS)):
            recording, last, lengths = play(mixer, np.random.default_rng(kind), kind), 0, set()
            for _ in range(60):
                piece, as_recorded = next(recording)
                self.assertEqual(len(piece), STEP_S * RATE_HZ)
                begins = not as_recorded or piece[300] == 301
                if not begins:
                    self.assertEqual(piece[300], last + 301)
                last = 0 if not as_recorded else last * (not begins) + len(piece)
                lengths.add(last)
            self.assertGreater(max(lengths), 3 * STEP_S * RATE_HZ, STEMS[kind])

    def test_the_loader_plays_every_class_for_every_slot(self):
        made_up.data()
        heard = torch.zeros(2, 5)
        for _, (tapes, as_recorded, worker) in zip(range(8), Tapes(2, seed=1), strict=False):
            self.assertEqual((tuple(tapes.shape), tuple(as_recorded.shape)), ((2, 5, STEP_S * RATE_HZ), (2, 5)))
            self.assertTrue(torch.isfinite(tapes).all())
            has_sound = tapes.abs().amax(-1) > 0
            self.assertTrue(as_recorded[: owner_slots(2)][has_sound[: owner_slots(2)]].all())
            self.assertFalse(as_recorded[owner_slots(2) :].any())
            heard += has_sound
        self.assertGreater((heard > 0).sum(), 7)

    def test_a_fan_that_none_of_his_sounds_was_recorded_with_stays_out_of_his_streams(self):
        made_up.data()
        mixer = VariedMixer("train")
        rooms = [row["path"] for row in mixer.pools["hiss"]["owner"]]
        self.assertEqual(louder_rooms(mixer), set())
        # A clip is stored at one level, and this gain makes it as loud as it was.
        for louder_db in (4, 13):
            row = mixer.pools["hiss"]["owner"][0]
            path = DATA / row["path"].replace(".wav", f"_{louder_db}.wav")
            shutil.copy(DATA / row["path"], path)
            self.addCleanup(path.unlink)
            gain = float(row["recorded_gain"]) * 10 ** (louder_db / 20)
            mixer.pools["hiss"]["owner"].append(row | {"path": path.relative_to(DATA).as_posix(), "recorded_gain": gain})
        usual, fan = (row["path"] for row in mixer.pools["hiss"]["owner"][-2:])
        self.assertEqual(louder_rooms(mixer), {fan})

        with (mock.patch.object(training_mixes, "VariedMixer", return_value=mixer),
              mock.patch.object(training_mixes, "play", side_effect=lambda *_: iter([(np.zeros(1), False)])) as played):
            next(iter(Tapes(3, seed=0)))
        for number, call in enumerate(played.call_args_list):
            pool = [row["path"] for row in call.args[0].pools["hiss"]["owner"]]
            self.assertEqual(pool, [*rooms, usual] + [fan] * (number >= owner_slots(3) * len(STEMS)))

    def test_without_a_sound_of_his_no_room_is_too_loud(self):
        made_up.data()
        mixer = VariedMixer("train")
        mixer.pools = {"hiss": mixer.pools["hiss"]} | {name: {} for name in STEMS[:HISS]}
        self.assertEqual(louder_rooms(mixer), set())

    def test_every_worker_plays_recordings_of_its_own(self):
        made_up.data()
        first = []
        for number in (0, 1):
            with mock.patch.object(training_mixes, "get_worker_info", return_value=SimpleNamespace(id=number)):
                tapes, _, worker = next(iter(Tapes(2, seed=1)))
            self.assertEqual(worker, number)
            first.append(tapes)
        self.assertFalse(torch.equal(*first))


class LossTest(unittest.TestCase):
    def setUp(self):
        torch.manual_seed(0)
        self.stems = torch.randn(4, 5, 48000) * 0.02
        self.stems[:, SPEECH] = talk(4)
        self.net = Net()
        self.on = torch.ones(4, 3)

    def test_a_perfect_output_costs_less_than_an_untouched_one(self):
        mix, target = self.stems.sum(1), self.stems[:, :2].sum(1)
        pauses = find_pauses(self.stems[:, SPEECH])
        perfect, untouched = (sum(click_losses(out, target, mix, pauses).values()) for out in (target, mix))
        self.assertLess(perfect, untouched - 0.3)

    def test_a_sound_to_keep_that_gets_quieter_costs(self):
        spectra = self.net.spectra(self.stems[:, KEEP])[1]
        only_keep = torch.zeros(4, 5, *spectra.shape[1:], dtype=spectra.dtype)
        only_keep[:, KEEP] = spectra
        sizes = self.net.sizes
        taps = torch.zeros(4, spectra.shape[1], sizes.taps, sizes.low_bins, dtype=torch.complex64)
        passes, eats = (float(lost_loss(self.net, only_keep, self.on, torch.full(spectra.shape, gain), taps))
                        for gain in (1.0, 0.1))
        self.assertLess(passes, 1e-6)
        self.assertGreater(eats, 0.3)

    def test_every_weight_gets_a_finite_gradient(self):
        quiz = torch.nn.Linear(self.net.sizes.hidden, self.net.sizes.bands * 5)
        past = all_losses(self.net, quiz, self.stems.flip(0), self.stems[:, :2].sum(1), self.on)[1]
        sum(all_losses(self.net, quiz, self.stems, self.stems[:, :2].sum(1), self.on, past)[0].values()).backward()
        for name, value in [*self.net.named_parameters(), *quiz.named_parameters()]:
            self.assertTrue(torch.isfinite(value.grad).all(), name)

    def test_two_steps_remember_what_one_long_step_does(self):
        cut = 41 * FRAME_SAMPLES
        for net in (random_net().net, random_gpu_net().net):
            quiz = torch.nn.Linear(net.sizes.hidden, net.sizes.bands * 5)
            whole, first, last = (self.stems, self.stems[..., :cut], self.stems[..., cut:])

            def past_of(stems, past=None):
                return all_losses(net, quiz, stems, stems[:, :2].sum(1), self.on, past)[1]

            expected, found = past_of(whole), past_of(last, past_of(first))
            for name in ("input", "low"):
                self.assertLess((expected[name] - found[name]).abs().max(), 1e-6, name)
            for name, value in expected["memory"].items():
                self.assertFalse(value.requires_grad)
                self.assertLess((value - found["memory"][name]).abs().max(), 1e-4, name)

    def test_two_steps_filter_as_one_long_step_does(self):
        for net in (random_net().net, random_gpu_net().net):
            quiz, seen, apply_to = torch.nn.Linear(net.sizes.hidden, net.sizes.bands * 5), [], net.apply_to

            def filter_and_note(*args, seen=seen, apply_to=apply_to):
                seen.append(apply_to(*args))
                return seen[-1]

            net.apply_to, past = filter_and_note, None
            for stems in (self.stems, self.stems[..., :41 * FRAME_SAMPLES], self.stems[..., 41 * FRAME_SAMPLES :]):
                is_first = len(seen) < 4
                past = all_losses(net, quiz, stems, stems[:, :2].sum(1), self.on, None if is_first else past)[1]
            # The mix comes first, then each stem alone.
            self.assertEqual(len(seen), 6)
            for expected, found in zip(seen[:2], seen[4:], strict=True):
                self.assertLess((expected[..., 41:, :] - found).abs().max(), 1e-6)

    def test_the_trainer_goes_on_from_the_step_before(self):
        assert_two_steps_end_where_one_long_step_does(self, train.Trainer("cpu"))

    def test_what_waits_for_the_next_step_keeps_no_whole_piece_in_memory(self):
        for net in (random_net().net, random_gpu_net().net):
            quiz = torch.nn.Linear(net.sizes.hidden, net.sizes.bands * 5)
            past = all_losses(net, quiz, self.stems, self.stems[:, :2].sum(1), self.on)[1]
            for name, value in (past | past.pop("memory")).items():
                self.assertEqual(value.untyped_storage().nbytes(), value.nbytes, name)

    def test_a_broken_step_changes_no_weight_and_is_forgotten(self):
        trainer = train.Trainer("cpu")
        streams, before = Streams(4, 4), trainer.net.encode.weight.detach().clone()
        trainer.learn(streams, self.stems * float("nan"), UNTOUCHED[:4], 1e-3)
        self.assertIsNone(streams.past)
        self.assertFalse(streams.life_left.any())
        self.assertTrue(torch.equal(before, trainer.net.encode.weight))
        trainer.learn(streams, self.stems, UNTOUCHED[:4], 1e-3)
        self.assertFalse(torch.equal(before, trainer.net.encode.weight))
        self.assertTrue(all(torch.isfinite(value).all() for value in streams.past["memory"].values()))


class RunTest(unittest.TestCase):
    def test_a_resumed_run_learns_what_an_uninterrupted_one_does(self):
        tapes = talk(20).unflatten(0, (4, 5))[..., : 10 * FRAME_SAMPLES] * 0.1

        def learn(trainer):
            for _ in range(3):
                for streams in trainer.streams_of(0, 4):
                    trainer.learn(streams, tapes, UNTOUCHED[:4], rate=1e-3)
            return trainer

        with tempfile.TemporaryDirectory() as folder, mock.patch.object(train, "LOADED_BATCH", 4):
            first = learn(train.Trainer("cpu"))
            first.save(Path(folder), spent_s=7.0)
            learn(first)
            resumed = train.Trainer("cpu")
            self.assertEqual(resumed.restore(Path(folder)), 7)
            learn(resumed)
        for expected, found in zip(first.weights, resumed.weights, strict=True):
            self.assertLess((expected - found).abs().max(), 1e-6)

    def test_a_run_starts_saves_and_goes_on(self):
        made_up.data()
        examples = list(make_examples(Mixer("val"), 99, {"keyboard_under_speech": 1, "everything": 1}))
        loader = mock.Mock(wraps=train.tape_loader)
        with mock.patch.multiple(train, LOADED_BATCH=8, WORKERS=1, tape_loader=loader):
            train.fit("made_up", examples, ALMOST_NO_HOURS, device="cpu")
            first = load("made_up").net.state_dict()
            for step in (2, 3):
                train.fit("made_up", examples, ALMOST_NO_HOURS, device="cpu", resume=True)
                saved = torch.load(RUNS / "made_up" / "last.pt", weights_only=True)
                self.assertEqual(saved["step"], step)
            with self.assertRaises(SystemExit):
                train.fit("made_up", examples, ALMOST_NO_HOURS, device="cpu")

        self.assertEqual(len({call.kwargs["seed"] for call in loader.call_args_list}), 3)
        later = load("made_up").net.state_dict()
        self.assertFalse(torch.equal(first["encode.weight"], later["encode.weight"]))
        lines = (RUNS / "made_up" / "log.csv").read_text(encoding="utf-8").splitlines()
        self.assertEqual([line.split(",")[0] for line in lines], ["step", "1", "2", "3"])

        # A resumed run writes into the log it began, so the names and their order have to stay.
        cases = [f"{title} {when}{hiss}" for hiss in ("", ", hiss off") for title in ("typing", "mouse")
                 for when in ("from a fresh start", "after room", "after speech", "after typing", "after silence")]
        older = [f"{measure}, {title} {place}" for measure in ("whole effect", "click itself")
                 for place in ("alone", "between words") for title in ("typing", "mouse")]
        with open(RUNS / "made_up" / "log.csv", newline="", encoding="utf-8") as file:
            columns = next(csv.reader(file))
        self.assertEqual([name for name in columns if not name.startswith("loss ")], [
            "step", "minutes", "rate", *(f"{case} left in" for case in cases),
            *(f"{name} {point}" for name in (*(f"each click, {case}" for case in cases), *older, "speech SI-SDR",
                                             "dropped things") for point in ("median", "worst_tenth"))])
