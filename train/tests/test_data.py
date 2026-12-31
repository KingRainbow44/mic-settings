import json
import re
import unittest
from pathlib import Path
from unittest import mock

import numpy as np
import soundfile as sf
from scipy.signal import butter, fftconvolve, sosfilt

import data_prep
import mix
from classes import OWNER_LABELS, REMOVE, TEST_ONLY_LABEL
from data_prep import HIGHPASS, clean_clip, cut, frame_db, split_recordings, without_room
from mix import (
    HISTORIES, HISTORY_FOLDER, STEMS, Mixer, give_room_to_hiss, make_examples, read_clips, read_manifest,
    refuse_a_leak, target_of,
)
from paths import DATA, HELDOUT, HELDOUT_OWNER, RECORDINGS, SPLIT_LIST
from put_in_app import CRATE
from tests import made_up
from training_mixes import VariedMixer

RECORD_RS = Path(__file__).parents[2] / "src/mic-settings/src/record/take.rs"


def names(label: str, count: int) -> list[str]:
    return [f"{label}/{label}_{number}.wav" for number in range(count)]


class ClassesTest(unittest.TestCase):
    @unittest.skipUnless((CRATE / "weights.bin").exists(), "the model crate has no network yet")
    def test_the_app_feeds_its_switches_in_the_order_we_train_them(self):
        body = (CRATE / "src" / "features.rs").read_text(encoding="utf-8")
        self.assertEqual(tuple(re.findall(r"as_input\(controls\.remove_(\w+)\)", body)), REMOVE)


class RecordingsTest(unittest.TestCase):
    def test_the_labels_are_those_of_the_recorder(self):
        body = re.search(r"enum Label \{(.*?)\}", RECORD_RS.read_text(encoding="utf-8"), re.S)[1]
        labels = [re.sub(r"(?<!^)(?=[A-Z])", "_", name).lower() for name in re.findall(r"\w+", body)]
        self.assertEqual(labels, [*OWNER_LABELS, TEST_ONLY_LABEL])

    def test_two_recordings_are_enough_to_hold_one_out(self):
        for count, held_out, validation in ((1, 0, 0), (2, 1, 0), (3, 1, 0), (10, 2, 1), (20, 4, 2)):
            found = list(split_recordings(names("typing", count), {}).values())
            self.assertEqual((found.count("test"), found.count("val")), (held_out, validation), count)
            self.assertEqual(len(found), count)

    def test_a_recording_never_changes_sides_when_more_arrive(self):
        known = {}
        for count in range(1, 30):
            new = split_recordings(names("mouse", count), known)
            self.assertEqual(known, {name: new[name] for name in known})
            known = new
        self.assertEqual(list(known.values()).count("test"), 6)

    def test_talking_while_typing_is_always_held_out(self):
        self.assertEqual(set(split_recordings(names(TEST_ONLY_LABEL, 5), {}).values()), {"test"})


def level_db(wav) -> float:
    return 10 * np.log10(np.mean(np.square(wav, dtype=float)) + 1e-20)


class WithoutRoomTest(unittest.TestCase):
    def setUp(self):
        self.room = np.random.default_rng(0).normal(0, 1e-3, 5 * made_up.RATE_HZ)
        self.time_s = np.arange(len(self.room)) / made_up.RATE_HZ
        # A word that dies away into the room over a third of a second.
        fades = np.clip((self.time_s - 1) / 0.02, 0, 1) * 10 ** (-9 * np.clip(self.time_s - 1.5, 0, None) / 3)
        self.word = 0.1 * fades * sum(np.sin(2 * np.pi * hz * self.time_s) for hz in (150, 300, 450, 2000))

    def test_only_the_room_goes_and_the_long_pause_is_silent(self):
        cleaned = without_room(self.word + self.room)
        self.assertEqual(len(cleaned), len(self.room))
        for first_s, last_s in ((0.1, 0.8), (3, 4.9)):
            pause = slice(int(first_s * made_up.RATE_HZ), int(last_s * made_up.RATE_HZ))
            self.assertLess(level_db(cleaned[pause]) - level_db(self.room[pause]), -40)
        self.assertLess(level_db(cleaned - self.word), level_db(self.room) - 5)

    def test_the_end_of_a_word_is_not_cut(self):
        cleaned = without_room(self.word + self.room)
        levels = level_db(self.room) + np.array([30, 20, 10, 5])
        for over_db, wanted_db in zip((30, 20, 10, 5), levels, strict=True):
            at = int(np.flatnonzero(frame_db(self.word, 480) > wanted_db)[-1]) * 480
            around = slice(at - 960, at + 960)
            self.assertGreater(level_db(cleaned[around]) - level_db(self.word[around]), -2, over_db)

    def test_a_soft_hiss_of_the_voice_a_quiet_click_and_a_breath_stay(self):
        noise = np.random.default_rng(1).normal(0, 1, len(self.room))
        soft = sosfilt(butter(4, [4000, 9000], "bandpass", fs=made_up.RATE_HZ, output="sos"), noise)
        for length_s, over_db in ((0.08, 5), (0.004, 15), (0.3, -1), (0.3, -4)):
            sound = soft * ((self.time_s > 2) & (self.time_s < 2 + length_s))
            place = slice(2 * made_up.RATE_HZ, int((2 + length_s) * made_up.RATE_HZ))
            sound *= 10 ** ((level_db(self.room) + over_db - level_db(sound[place])) / 20)
            cleaned = without_room(sound + self.room)
            change_db = level_db(cleaned[place]) - level_db(sound[place])
            # Above 0 the room came along with it.
            self.assertTrue(-2 < change_db < 0.4, (length_s, change_db))

    def test_a_deep_thump_in_few_frequencies_stays(self):
        thump = 0.05 * np.sin(2 * np.pi * 100 * self.time_s) * ((self.time_s > 2) & (self.time_s < 2.1))
        cleaned = without_room(thump + self.room)
        self.assertGreater(level_db(cleaned[96000:100800]) - level_db(thump[96000:100800]), -0.5)

    def test_a_rumble_that_the_chain_filters_out_is_no_sound(self):
        rumble = 0.02 * np.sin(2 * np.pi * 10 * self.time_s) * np.clip(1 - np.abs(self.time_s - 4) / 0.5, 0, 1)
        cleaned = sosfilt(HIGHPASS, without_room(self.word + self.room + rumble))
        self.assertLess(level_db(cleaned[180000:200000]) - level_db(self.room), -20)

    def test_silence_stays_silence(self):
        self.assertFalse(without_room(np.zeros(48000, np.float32)).any())


class PreparedDataTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made_up.data()

    def test_every_label_arrives_in_its_class(self):
        owned = {(row["group"], row["class"]) for row in read_clips() if row["source"] == "owner"}
        self.assertEqual(owned, {(f"owner_{label}", name) for label, name in OWNER_LABELS.items()})

    def test_a_recording_is_whole_on_one_side(self):
        splits = json.loads(SPLIT_LIST.read_text(encoding="utf-8"))
        pieces = [row for row in read_clips() if row["source"] == "owner"]
        self.assertGreater(len(pieces), len(splits))
        for row in pieces:
            self.assertEqual(row["split"], splits[row["source_id"]], row["path"])
        for label in OWNER_LABELS:
            sides = {side for name, side in splits.items() if name.startswith(f"{label}/")}
            self.assertEqual(sides, {"train", "test"}, label)

    def test_training_never_draws_a_held_out_clip(self):
        splits = {row["path"]: row["split"] for row in read_clips()}
        drawn, mixer = set(), VariedMixer("train")
        for seed in range(60):
            _, used = mixer.example(np.random.default_rng(seed), STEMS, 2 * made_up.RATE_HZ)
            drawn |= {clip for clips in used.values() for clip in clips if clip in splits}
        self.assertEqual({splits[clip] for clip in drawn}, {"train"})
        self.assertTrue(any("owner" in clip for clip in drawn))

    def test_the_held_out_sets_hold_only_held_out_recordings(self):
        for folder, is_owner in ((HELDOUT, False), (HELDOUT_OWNER, True)):
            refuse_a_leak(folder)
            manifest = json.loads((folder / "manifest.json").read_text(encoding="utf-8"))
            clips = {clip for item in manifest for used in item["clips"].values() for clip in used}
            self.assertEqual({"owner" in clip for clip in clips - {"synthetic"}}, {is_owner})

    def test_a_held_out_set_with_a_training_clip_is_refused(self):
        trained = next(row["path"] for row in read_clips() if row["split"] == "train")
        folder = DATA / "leaking"
        folder.mkdir(exist_ok=True)
        for clips in ([trained], ["clips/keyboard/unknown.wav"]):
            (folder / "manifest.json").write_text(json.dumps([{"name": "one", "clips": {"keyboard": clips}}]))
            with self.assertRaises(SystemExit):
                refuse_a_leak(folder)

    def test_a_piece_without_a_sound_in_it_is_left_out(self):
        path = RECORDINGS / "typing" / "quiet.wav"
        sf.write(path, made_up.fan(np.random.default_rng(0), 10), made_up.RATE_HZ, subtype="FLOAT")
        self.addCleanup(path.unlink)
        self.assertEqual(clean_clip(cut("typing/quiet.wav", "train")[0])[1], "nothing happens in it")

    def test_a_take_of_the_owner_is_mixed_as_he_recorded_it(self):
        mixer = Mixer("test", ("owner",))
        for label, name in OWNER_LABELS.items():
            used, samples = [], 4 * made_up.RATE_HZ
            sound, wav = mixer.take(np.random.default_rng(2), name, samples, used, None, None, None)
            row = next(row for row in read_clips() if row["path"] == used[0])
            take = sf.read(RECORDINGS / row["source_id"], dtype="float32")[0]
            raw = sosfilt(HIGHPASS, take)
            part = wav[made_up.RATE_HZ :][:9600]
            apart = fftconvolve(raw**2, np.ones(len(part)), "valid") - 2 * fftconvolve(raw, part[::-1], "valid")
            at = int(np.argmin(apart))
            self.assertLess(np.abs(raw[at : at + len(part)] - part).max(), 2e-3 * np.abs(raw).max(), label)
            alone = raw if name == "hiss" else sosfilt(HIGHPASS, without_room(take))
            # Long enough for a word, between them there is nothing left to compare.
            part = sound[made_up.RATE_HZ :][: made_up.RATE_HZ]
            self.assertGreater(np.abs(part).max(), 0.1 * np.abs(raw).max(), label)
            self.assertLess(np.abs(alone[at : at + len(part)] - part).max(), 2e-3 * np.abs(raw).max(), label)

    def test_the_owner_s_takes_come_up_untouched_beside_the_public_ones(self):
        mixer = Mixer("train")
        untouched = [mixer.take(np.random.default_rng(seed), "mouse", 4800, [], None, np.ones(1), 0)[1] is not None
                     for seed in range(200)]
        self.assertTrue(40 < sum(untouched) < 95, sum(untouched))
        public = Mixer("train", ("public",))
        self.assertEqual({public.take(np.random.default_rng(seed), "mouse", 4800, [], None, np.ones(1), 0)[1]
                          for seed in range(20)}, {None})

    def test_every_take_but_the_room_has_a_twin_without_the_room(self):
        for row in read_clips():
            has_room = row["source"] == "owner" and row["class"] != "hiss"
            self.assertEqual(bool(row["without_room"]), has_room, row["path"])
            if has_room:
                wav, twin = (sf.read(DATA / row[name])[0] for name in ("path", "without_room"))
                self.assertEqual(len(wav), len(twin), row["path"])
                # The made-up clicks come so fast that the room between them never goes as a whole.
                quietest = np.argsort(frame_db(wav, 480))[: len(wav) // 480 // 10]
                limit_db = -30 if row["class"] == "speech" else -5
                self.assertLess(np.median(frame_db(twin, 480)[quietest] - frame_db(wav, 480)[quietest]), limit_db)
                self.assertGreater(level_db(twin) - level_db(wav), -0.1)

    def test_a_piece_that_is_all_sound_is_cleaned_by_the_pauses_of_its_take(self):
        rng, path = np.random.default_rng(0), RECORDINGS / "keep" / "long.wav"
        pours = rng.normal(0, 0.02, 20 * made_up.RATE_HZ)
        pours[: 8 * made_up.RATE_HZ] = 0
        sf.write(path, pours + rng.normal(0, 1e-4, len(pours)), made_up.RATE_HZ, subtype="FLOAT")
        self.addCleanup(path.unlink)
        with mock.patch.object(data_prep, "MIN_OWNER_EVENT_DB", 0):
            row, reason = clean_clip(cut("keep/long.wav", "train")[1])
        self.assertEqual(reason, "")
        wav, twin = (sf.read(DATA / row[name])[0] for name in ("path", "without_room"))
        self.assertGreater(level_db(twin) - level_db(wav), -0.1)
        for name in ("path", "without_room"):
            (DATA / row[name]).unlink()

    def test_the_room_in_a_mix_that_is_turned_down_goes_down_with_it(self):
        mixer, sound, whole = Mixer("test", ("owner",)), np.full(100, 1.5, np.float32), np.full(100, 1.96, np.float32)
        with mock.patch.object(Mixer, "take", return_value=(sound, whole)):
            stems, _, rooms = mixer.example_and_room(np.random.default_rng(0), ("speech",), 100)
        np.testing.assert_allclose(stems[0], 0.98, atol=1e-6)
        np.testing.assert_allclose(rooms[0], 0.23, atol=1e-6)
        self.assertFalse(rooms[1:].any())

    def test_a_take_that_is_bent_comes_without_its_room(self):
        mixer = VariedMixer("train", ("owner",))
        row = next(row for row in read_clips() if row["split"] == "train" and row["source_id"].startswith("typing/"))
        wav = mixer.read(np.random.default_rng(0), row, 60)
        twin, _ = sf.read(DATA / row["without_room"])
        self.assertLess(np.abs(wav[480:-480] - twin[480:-480]).max(), 1e-6)

    def test_with_hiss_on_his_room_belongs_to_the_hiss_and_not_to_a_sound_that_stays(self):
        items = {item["scenario"]: item for item in read_manifest(HELDOUT_OWNER)}
        for scenario in ("speech_only", "hiss_under_speech"):
            item = items[scenario]
            stems = {name: sf.read(HELDOUT_OWNER / item["name"] / f"{name}.wav")[0] for name in item["stems"]}
            mix_wav = sf.read(HELDOUT_OWNER / item["name"] / "mix.wav")[0]
            self.assertEqual([*stems], ["speech", "hiss"])
            np.testing.assert_allclose(stems["speech"] + stems["hiss"], mix_wav, atol=1e-6)
            quietest = np.argsort(frame_db(mix_wav, 480))[:100]
            self.assertLess(np.median(frame_db(stems["speech"], 480)[quietest]), -100, scenario)
        # With hiss off, and in a sound that goes, his takes are whole as before.
        for scenario in ("keyboard_only", "mouse_after_room", "keyboard_under_speech"):
            self.assertEqual(items[scenario]["stems"], [*mix.SCENARIOS[scenario].stems])
        public = {item["scenario"]: item["stems"] for item in read_manifest(HELDOUT)}
        self.assertEqual(public, {name: [*plan.stems] for name, plan in mix.SCENARIOS.items()})

    def test_his_room_goes_with_hiss_on_and_stays_with_hiss_off(self):
        rng = np.random.default_rng(0)
        sounds, rooms = rng.normal(0, 1, (2, 5, 100)).astype(np.float32)
        rooms[-1] = 0
        whole = sounds + rooms
        for number in range(8):
            switches = np.array([number >> bit & 1 for bit in range(3)])
            stems = give_room_to_hiss(whole, rooms, switches)
            np.testing.assert_allclose(stems.sum(0), whole.sum(0), atol=1e-5)
            stays = np.r_[1, 1, 1 - switches].astype(bool)
            wanted = (sounds if switches[-1] else whole)[stays].sum(0)
            np.testing.assert_allclose(target_of(stems, switches), wanted, atol=1e-5, err_msg=str(switches))
            for kind in np.flatnonzero(~stays[:4]):
                np.testing.assert_array_equal(stems[kind], whole[kind])

    def test_every_history_comes_in_front_of_the_very_same_sounds(self):
        class_of = {row["path"]: row["class"] for row in read_clips()} | {"synthetic": "hiss"}
        for folder in (HELDOUT, HELDOUT_OWNER):
            items = {item["scenario"]: item for item in read_manifest(folder)}
            for name in ("keyboard", "mouse", "keep"):
                stems = [sf.read(folder / f"{name}_after_{history}_000" / f"{name}.wav")[0]
                         for history in ("nothing", *HISTORIES)]
                self.assertTrue(all(np.array_equal(stems[0], stem) for stem in stems[1:]), name)
                self.assertNotIn("history", items[f"{name}_after_nothing"])
                for history in HISTORIES:
                    item = items[f"{name}_after_{history}"]
                    heard = sf.read(folder / HISTORY_FOLDER / f"{item['history']}.wav")[0]
                    self.assertEqual(np.abs(heard).max() > 0, history != "silence")
                    classes = {class_of[clip] for clip in item["clips"]["history"]}
                    self.assertEqual(classes, set(HISTORIES[history]))

    def test_no_sound_that_is_scored_is_in_its_own_history(self):
        typing = [f"keyboard_after_typing{setting}" for setting in ("", "_hiss_off")]
        with mock.patch.object(mix, "HISTORY_S", 2):
            made = list(make_examples(Mixer("test", ("owner",)), 1, dict.fromkeys(typing, 12)))
        self.assertEqual(len(made), 24)
        heard = {}
        for item, _, history in made:
            self.assertTrue(item["clips"]["history"])
            self.assertFalse(set(item["clips"]["history"]) & set(item["clips"]["keyboard"]), item["name"])
            self.assertTrue(np.array_equal(heard.setdefault(item["history"], history), history), item["name"])
        self.assertEqual([item["history"] for item, *_ in made[:12]], [item["history"] for item, *_ in made[12:]])
        self.assertLess(len(heard), 12)

    def test_a_take_too_short_for_a_history_of_its_own_makes_no_example(self):
        mixer = Mixer("test", ("owner",))
        del mixer.pools["keyboard"]["owner"][1:]
        made = [item["scenario"] for item, *_ in make_examples(
            mixer, 1, {"keyboard_after_typing": 1, "mouse_after_silence": 1})]
        self.assertEqual(made, ["mouse_after_silence"])

    def test_the_owner_s_own_setting_is_scored_after_every_history(self):
        items = {item["scenario"]: item for item in read_manifest(HELDOUT_OWNER)}
        for name in ("keyboard", "mouse"):
            for history in HISTORIES:
                item, other = items[f"{name}_after_{history}_hiss_off"], items[f"{name}_after_{history}"]
                self.assertEqual(item["switches"], {"keyboard": True, "mouse": True, "hiss": False})
                self.assertEqual((item["history"], item["clips"]), (other["history"], other["clips"]))

    def test_a_history_from_training_is_a_leak_too(self):
        trained = next(row["path"] for row in read_clips() if row["split"] == "train")
        folder = DATA / "leaking_history"
        folder.mkdir(exist_ok=True)
        (folder / "manifest.json").write_text(json.dumps([{"name": "one", "clips": {"history": [trained]}}]))
        with self.assertRaises(SystemExit):
            refuse_a_leak(folder)

    def test_without_the_class_of_its_history_a_scenario_is_not_made(self):
        mixer = Mixer("test", ("owner",))
        del mixer.pools["speech"]
        made = [item["scenario"] for item, *_ in make_examples(
            mixer, 1, {"mouse_after_speech": 1, "mouse_after_nothing": 1})]
        self.assertEqual(made, ["mouse_after_nothing"])

    def test_the_same_seed_gives_the_same_mix(self):
        first, again = (Mixer("val").example(np.random.default_rng(3), STEMS, 96000)[0] for _ in range(2))
        self.assertTrue(np.array_equal(first, again))
