import io
import json
import shutil
import sys
import unittest
from collections import deque
from contextlib import redirect_stdout
from unittest import mock

import numpy as np
import soundfile as sf
import torch

import score as scorer
from classes import REMOVE
from mix import ALL_OFF, HISTORY_FOLDER, SCENARIOS, Mixer, read_manifest, write_heldout
from paths import DATA, HELDOUT, HELDOUT_OWNER, SCORES
from score import (
    AFTER, ALL_ALONE, CAP_DB, CLICKS_ALONE, FRAME_SAMPLES, HEARD_OVER_DB, HEARING_DBFS, KEPT_BEFORE_ROOM, LIMIT_MEASURE,
    MEASURES, ROOM_WINDOWS_S, end_of_sound, find_each_click, heard_lines, look_ahead, measure_delay,
    measure_stream, missing_lines, ratio_db, report_lines, room_after, room_lines, room_verdict, score, score_example,
    score_examples, score_room_after, summarise, verdict, what_is_left,
)
from tests import made_up

ON = (True, True, True)


class Gain:
    """Turns everything down by one gain, one frame late."""

    parameter_count = 0
    delay_samples = FRAME_SAMPLES

    def __init__(self, gain: float):
        self.name = f"gain_{gain}"
        self.gain = gain

    def listen(self, history, switches):
        return {"heard": float(np.abs(history).max())}

    def process(self, wav, switches, state=None):
        return np.concatenate([np.zeros(FRAME_SAMPLES, np.float32), wav[:-FRAME_SAMPLES]]) * np.float32(self.gain)

    def leftover(self, mix, stem, switches, state=None):
        return self.process(stem, switches, state)

    def stream(self, switches):
        queue = deque([np.zeros(FRAME_SAMPLES, np.float32)])

        def push(frame):
            queue.append(frame * np.float32(self.gain))
            return queue.popleft()

        return push


class Spoiled(Gain):
    """Mutes everything until it has heard a sound before. Then it lets everything through."""

    def process(self, wav, switches, state=None):
        return super().process(wav, switches) * np.float32(state is not None and state["heard"] > 0)


class NeedsHissOn(Gain):
    """Mutes everything while hiss is on, and does nothing with hiss off."""

    def process(self, wav, switches, state=None):
        return super().process(wav, switches) * np.float32(not switches[2])


class Hummer(Gain):
    """Adds the same hum to everything."""

    def process(self, wav, switches, state=None):
        return super().process(wav, switches) + np.float32(0.01) * np.sin(np.arange(len(wav)) / 50).astype(np.float32)


class Peeker(Gain):
    """Looks one frame into the future and claims no delay."""

    delay_samples = 0

    def process(self, wav, switches, state=None):
        return np.concatenate([wav[FRAME_SAMPLES:], np.zeros(FRAME_SAMPLES, np.float32)])


class Ducker(Gain):
    """Mutes every frame that holds a click, and the voice in it as well."""

    def __init__(self, clicks, gains):
        super().__init__(1)
        self.has_click = np.abs(clicks.reshape(-1, FRAME_SAMPLES)).max(1) > 0
        self.gains = gains
        self.clicks = clicks

    def drawn_out(self, gains):
        return np.repeat(gains, FRAME_SAMPLES).astype(np.float32)

    def process(self, wav, switches, state=None):
        hears_clicks = np.dot(wav, self.clicks) > 0.5 * np.dot(self.clicks, self.clicks)
        gains = np.where(self.has_click & hears_clicks, self.gains, 1)
        return super().process(wav * self.drawn_out(gains), switches)

    def leftover(self, mix, stem, switches, state=None):
        return super().process(stem * self.drawn_out(self.gains), switches)


def talk_with_clicks():
    """Returns speech, clicks in every third frame, and which frames belong to a word."""
    speech_db = np.full(600, -90.0)
    speech_db[100:200], speech_db[300:350], speech_db[500:550] = -20, -59, -61
    # A word reaches 40 dB below the loudest frame, and two frames to each side.
    is_word = np.zeros(600, bool)
    is_word[98:202] = is_word[298:352] = True

    tone = np.sin(2 * np.pi * np.arange(FRAME_SAMPLES) / 48)
    speech = (10 ** (speech_db / 20)[:, None] * tone).reshape(-1).astype(np.float32)
    clicks = np.zeros_like(speech)
    clicks[FRAME_SAMPLES // 2 :: 3 * FRAME_SAMPLES] = 0.1
    return speech, clicks, is_word


def score_talk(candidate, speech, clicks) -> dict:
    item = {"name": "one", "scenario": "keyboard_under_speech", "keep_group": "unsorted",
            "switches": {"keyboard": True, "mouse": True, "hiss": False}}
    return score_example(candidate, item, {"speech": speech, "keyboard": clicks})["classes"]["keyboard"]


def made_up_results(scenario: str, name: str, values: list[float], *numbers: str, switches=ON) -> list[dict]:
    return [{"scenario": scenario, "keep_group": "drops_thumps", "switches": dict(zip(REMOVE, switches, strict=True)),
             "classes": {name: dict.fromkeys(numbers, value)}} for value in values]


class KnownAnswerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made_up.data()

    def numbers_of(self, candidate):
        report = score(candidate, HELDOUT)
        self.assertEqual(report["examples"], len(SCENARIOS))
        for result in report["results"]:
            for name, numbers in result["classes"].items():
                for number, values in numbers.items():
                    if number in ("stands_out_db", "left_dbfs"):
                        continue
                    for value in values if isinstance(values, list) else [values]:
                        yield (result["name"], name, number), number, value

    def test_a_remover_that_does_nothing_scores_nothing(self):
        for where, number, value in self.numbers_of(Gain(1)):
            if number == "si_sdr_db":
                self.assertGreater(value, 60, where)
            else:
                self.assertAlmostEqual(value, 0, 2, where)

    def test_a_remover_that_halves_everything_scores_6_db(self):
        for where, number, value in self.numbers_of(Gain(0.5)):
            if number != "si_sdr_db":
                self.assertAlmostEqual(value, -6.02 if number == "level_change_db" else 6.02, 2, where)

    def test_a_remover_that_mutes_everything_removes_all_and_keeps_nothing(self):
        for where, number, value in self.numbers_of(Gain(0)):
            self.assertEqual(value, -CAP_DB if number in ("level_change_db", "si_sdr_db") else CAP_DB, where)


class HistoryTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made_up.data()

    def test_a_network_that_fails_after_a_history_misses_the_limit(self):
        report = score(Spoiled(1), HELDOUT)
        found = report["verdict"][LIMIT_MEASURE]
        for title, numbers in found["numbers"].items():
            is_spoiled = "fresh" not in title and "silence" not in title
            self.assertEqual(numbers["share_left_in"], is_spoiled, title)
        self.assertFalse(found["median_meets"] or found["worst_tenth_meets"])
        self.assertTrue(report["verdict"]["whole effect"]["numbers"]["typing alone"]["median"] == CAP_DB)
        lines = report_lines(report["summary"])
        for title in CLICKS_ALONE:
            self.assertEqual(sum(line.startswith(f"  {title}: ") for line in lines), 1, title)
        self.assertEqual(len(CLICKS_ALONE), 4 * len(AFTER))

    def test_a_network_that_removes_every_click_after_every_history_meets_it(self):
        found = score(Gain(0), HELDOUT)["verdict"][LIMIT_MEASURE]
        self.assertTrue(found["median_meets"] and found["worst_tenth_meets"])

    def test_a_history_is_heard_with_the_switches_of_its_clip(self):
        candidate = Gain(1)
        candidate.listen = lambda history, switches: {"switches": switches}
        candidate.process = lambda wav, switches, state: self.assertEqual(state["switches"], switches) or wav
        score_examples(candidate, [
            ({"name": "one", "scenario": "hiss_only", "keep_group": "unsorted", "history": "room_0",
              "switches": dict(zip(REMOVE, switches, strict=True))}, {"hiss": np.ones(4800, np.float32)}, np.zeros(480))
            for switches in (ON, (True, True, False))])

    def test_what_is_missing_names_the_class_without_clips(self):
        for lacking in ("keep", "mouse"):
            missing = [name for name, plan in SCENARIOS.items() if lacking in plan.stems]
            lines = missing_lines(missing)
            self.assertEqual(len(lines), len(missing))
            for name, line in zip(missing, lines, strict=True):
                self.assertEqual(line, f"MISSING: {name}. The set has no clips of {lacking}")
        line, = missing_lines(["keyboard_after_typing"])
        self.assertIn("history", line)

    def test_a_network_that_fails_with_hiss_off_misses_the_limit(self):
        found = score(NeedsHissOn(1), HELDOUT)["verdict"][LIMIT_MEASURE]
        for title, numbers in found["numbers"].items():
            self.assertEqual(numbers["share_left_in"], "hiss off" in title, title)
        self.assertFalse(found["median_meets"] or found["worst_tenth_meets"])

    def test_a_scenario_the_set_can_not_build_is_named_and_misses(self):
        mixer = Mixer("test", ("owner",))
        del mixer.pools["keep"], mixer.pools["mouse"]
        folder = DATA / "no_keep"
        write_heldout(folder, mixer, {"keyboard_only": 1, "keep_after_nothing": 1, "mouse_after_nothing": 1})
        report = score(Gain(0), folder)
        self.assertEqual(report["missing"], [name for name in SCENARIOS if name != "keyboard_only"])
        self.assertFalse(report["verdict"][LIMIT_MEASURE]["median_meets"])
        self.assertIn("  mouse from a fresh start: not scored", report_lines(report["summary"]))


class GiveWayTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made_up.data()

    def score_beside_the_owner(self, looks: mock.Mock, on_the_gpu: bool) -> None:
        with (mock.patch.object(scorer, "the_owner_needs_the_gpu", looks),
              mock.patch.object(scorer, "EXAMPLES_PER_LOOK", 5),
              mock.patch.object(torch.cuda, "is_initialized", return_value=on_the_gpu)):
            score(Gain(1), HELDOUT)

    def test_a_score_on_the_gpu_keeps_looking_and_stops_for_the_owner(self):
        self.assertEqual(len(SCENARIOS), 35)
        looks = mock.Mock(return_value=False)
        self.score_beside_the_owner(looks, on_the_gpu=True)
        # Seven for the clips, and one for the three after which the room goes on.
        self.assertEqual(looks.call_count, 8)

        looks = mock.Mock(side_effect=[False, True])
        with self.assertRaises(SystemExit):
            self.score_beside_the_owner(looks, on_the_gpu=True)
        self.assertEqual(looks.call_count, 2)

    def test_a_score_on_the_cpu_never_asks_for_the_gpu(self):
        looks = mock.Mock()
        self.score_beside_the_owner(looks, on_the_gpu=False)
        looks.assert_not_called()


def bursts(level: float, hz: float, places, seconds: int = 10) -> np.ndarray:
    """Returns silence with a tone of 5 ms at each place, in seconds."""
    wav, time_s = np.zeros(seconds * made_up.RATE_HZ), np.arange(240) / made_up.RATE_HZ
    for place in places:
        at = int(place * made_up.RATE_HZ)
        wav[at : at + 240] = level * np.sin(2 * np.pi * hz * time_s) * np.hanning(240)
    return wav


def each_click_db(name, stem, left, room_stays) -> list[float]:
    return scorer.each_click_db(*find_each_click(name, stem, left), room_stays)


class EachClickTest(unittest.TestCase):
    places = np.arange(20) * 0.4 + 0.5

    def test_a_click_that_goes_down_by_less_than_10_db_was_left_in(self):
        results = made_up_results("keyboard_only", "keyboard", [9.0, 9.9, 10.1, 30.0, 0.0], "each_click_db")
        self.assertEqual(summarise(results)["keyboard"]["each_click_db"]["share_left_in"], 0.6)

    def test_a_knock_below_4_khz_is_no_mouse(self):
        knocks = bursts(0.1, 1200, self.places) + np.random.default_rng(0).normal(0, 1e-3, 480000)
        self.assertEqual([len(each_click_db(name, knocks, knocks, room_stays=False)) for name in ("keyboard", "mouse")],
                         [20, 0])

    def test_clicks_that_stay_are_not_hidden_by_those_that_go(self):
        stem = bursts(0.1, 1200, self.places) + np.random.default_rng(0).normal(0, 1e-4, 480000)
        left = bursts(0.1, 1200, self.places[::4])
        found = np.array(each_click_db("keyboard", stem, left + 1e-6, room_stays=False))
        self.assertEqual(len(found), 20)
        self.assertEqual(int((found < 1).sum()), 5)
        self.assertEqual(int((found > 30).sum()), 15)

    def test_a_mouse_is_found_by_what_it_has_above_4_khz(self):
        rumble = 0.01 * np.sin(2 * np.pi * 300 * np.arange(480000) / made_up.RATE_HZ)
        stem = rumble + bursts(0.005, 9000, self.places) + np.random.default_rng(0).normal(0, 1e-5, 480000)
        self.assertEqual(len(each_click_db("mouse", stem, stem, room_stays=False)), 20)
        # Only the rumble goes, and every click is still there.
        self.assertLess(max(each_click_db("mouse", stem, stem - rumble, room_stays=False)), 0.1)

    def test_what_stays_of_a_click_below_its_band_counts(self):
        noise, thump = np.random.default_rng(0).normal(0, 1e-5, 480000), bursts(0.1, 150, self.places)
        for name, hz in (("keyboard", 1200), ("mouse", 9000)):
            found = each_click_db(name, bursts(0.1, hz, self.places) + thump + noise, thump, room_stays=False)
            self.assertEqual(len(found), 20)
            self.assertLess(max(found), 4, name)

    def test_a_room_that_has_to_stay_is_no_click_that_stayed(self):
        room, other_room = np.random.default_rng(0).normal(0, 3e-3, (2, 480000))
        clicks = bursts(0.1, 9000, self.places)
        for left_db, is_enough in ((None, True), (-26, True), (-14, False), (0, False)):
            left = other_room + clicks * (0 if left_db is None else 10 ** (left_db / 20))
            found = each_click_db("mouse", room + clicks, left, room_stays=True)
            self.assertEqual(len(found), 20)
            self.assertEqual(min(found) > 20, is_enough, left_db)
        self.assertLess(max(each_click_db("mouse", room + clicks, other_room, room_stays=False)), 20)

        candidate, stems = Gain(1), {"mouse": (room + clicks).astype(np.float32)}
        candidate.leftover = lambda *_: other_room
        for hiss, is_enough in ((False, True), (True, False)):
            item = {"name": "one", "scenario": "mouse_only", "keep_group": "unsorted",
                    "switches": {"keyboard": True, "mouse": True, "hiss": hiss}}
            found = score_example(candidate, item, stems)["classes"]["mouse"]["each_click_db"]
            self.assertEqual(min(found) > 20, is_enough)

    def test_digital_silence_is_no_floor(self):
        noise = np.random.default_rng(0).normal(0, 1e-4, 480000)
        noise[96000:] = 0
        stem = noise + bursts(0.1, 9000, [1])
        self.assertEqual(len(each_click_db("mouse", stem, stem, room_stays=False)), 1)
        # Taken as the floor, it would turn this noise into clicks.
        self.assertEqual(len(each_click_db("mouse", 50 * noise, noise, room_stays=False)), 0)
        self.assertEqual(each_click_db("mouse", np.zeros(48000), np.zeros(48000), room_stays=False), [])


def noise(level_db: float, seconds: int = 10, seed: int = 0) -> np.ndarray:
    return np.random.default_rng(seed).normal(0, 10 ** (level_db / 20), seconds * made_up.RATE_HZ)


def burst_db(level: float) -> float:
    """Returns how loud the 5 ms of one of the bursts are, in dBFS."""
    return 10 * np.log10(level**2 * 3 / 16)


class StandsOutTest(unittest.TestCase):
    places = np.arange(20) * 0.4 + 0.5

    def left_of(self, left, name="keyboard", raw_hz=1200) -> dict[str, np.ndarray]:
        stem = noise(-50, seed=1) + bursts(0.3, raw_hz, self.places)
        found = {number: np.array(values)
                 for number, values in what_is_left(*find_each_click(name, stem, left)).items()}
        self.assertEqual([len(values) for values in found.values()], [20, 20])
        return found

    def test_a_click_is_held_against_the_cleaned_floor(self):
        for floor_db, level in ((-70, 0.03), (-50, 0.1), (-80, 0.003)):
            found = self.left_of(noise(floor_db) + bursts(level, 1200, self.places))
            expected_db = burst_db(level) - floor_db
            self.assertLess(np.abs(found["stands_out_db"] - expected_db).max(), 1.5, floor_db)
            self.assertLess(np.abs(found["left_dbfs"] - burst_db(level)).max(), 0.5, floor_db)

    def test_the_floor_is_the_one_near_the_click(self):
        left = noise(-50)
        left[240000:] *= 0.1
        found = self.left_of(left + bursts(0.1, 1200, self.places))["stands_out_db"]
        early, late = found[self.places < 3.5], found[self.places > 6.5]
        self.assertAlmostEqual(np.median(late) - np.median(early), 20, delta=1)

    def test_a_quiet_moment_within_1_s_to_either_side_is_the_floor(self):
        time_s, click = np.arange(480000) / made_up.RATE_HZ, bursts(0.3, 1200, [5.0])
        for starts_s in (4.1, 5.4):
            left = np.where((time_s >= starts_s) & (time_s < starts_s + 0.5), noise(-70), noise(-45)) + click * 0.1
            found = what_is_left(*find_each_click("keyboard", noise(-50, seed=1) + click, left))["stands_out_db"]
            self.assertEqual(len(found), 1)
            self.assertAlmostEqual(found[0], burst_db(0.03) + 70, delta=2, msg=starts_s)

    def test_a_click_over_digital_silence_stands_out_the_most(self):
        silent, quiet = (self.left_of(floor + bursts(0.03, 1200, self.places)) for floor in (0, noise(-70)))
        self.assertTrue(np.isfinite(silent["stands_out_db"]).all())
        self.assertGreater(silent["stands_out_db"].min(), quiet["stands_out_db"].max() + 15)
        self.assertLess(np.abs(silent["stands_out_db"] - burst_db(0.03) + HEARING_DBFS).max(), 0.2)

    def test_silence_the_remover_makes_now_and_then_is_the_floor(self):
        is_silent = np.arange(480000) // 4800 % 5 < 3
        found = self.left_of(np.where(is_silent, 0, noise(-45)) + bursts(0.03, 1200, self.places))
        self.assertLess(np.abs(found["stands_out_db"] - burst_db(0.03) + HEARING_DBFS).max(), 1.5)

    def test_a_remover_that_leaves_digital_silence_leaves_nothing_to_hear(self):
        found = self.left_of(np.zeros(480000))
        self.assertTrue((found["stands_out_db"] == 0).all())
        self.assertLess(found["left_dbfs"].max(), HEARING_DBFS)

    def test_digital_silence_between_two_clips_is_no_floor(self):
        room = noise(-50)
        room[np.arange(480000) % 19200 > 9600] = 0
        places = np.arange(20) * 0.4 + 0.1
        found = what_is_left(*find_each_click("keyboard", room + bursts(0.3, 1200, places), room))["stands_out_db"]
        self.assertEqual(len(found), 20)
        self.assertLess(max(found), HEARD_OVER_DB)

    def test_a_click_with_nothing_around_it_in_the_raw_sound_is_no_floor_of_its_own(self):
        for places in ([5.0], [5.0, 5.1], self.places):
            clicks = bursts(0.1, 1200, places)
            found = what_is_left(*find_each_click("keyboard", clicks, clicks * 0.1))["stands_out_db"]
            self.assertEqual(len(found), len(places))
            self.assertLess(np.abs(np.array(found) - burst_db(0.01) + HEARING_DBFS).max(), 0.2)

    def test_long_clicks_over_digital_silence_are_no_floor_either(self):
        time_s = np.arange(480000) / made_up.RATE_HZ
        # One rings on for 60 ms, the others come so often that they fill a good part of the time.
        for every_s, first_s, last_s, long_s, count in ((10, 0, 10, 0.06, 1), (0.1, 1, 9, 0.025, 80)):
            since_s = np.where((time_s >= first_s) & (time_s < last_s), (time_s - every_s / 2) % every_s, every_s)
            rings = 0.1 * np.sin(2 * np.pi * 1200 * time_s) * np.exp(-since_s / 0.015) * (since_s < long_s)
            found = what_is_left(*find_each_click("keyboard", rings, rings * 0.1))["stands_out_db"]
            self.assertEqual(len(found), count)
            self.assertGreater(min(found), 40)

    def test_what_rings_on_after_the_clicks_is_no_floor(self):
        after_a_click = (np.arange(480000) - 24000) % 19200
        left = np.where((after_a_click > 1440) & (after_a_click < 13000), noise(-45), noise(-70))
        found = self.left_of(left + bursts(0.03, 1200, self.places))["stands_out_db"]
        self.assertLess(np.abs(found - burst_db(0.03) - 70).max(), 2)

    def test_a_click_is_heard_where_it_stands_out_more(self):
        rumble = 0.03 * np.sin(2 * np.pi * 300 * np.arange(480000) / made_up.RATE_HZ)
        in_its_band = self.left_of(rumble + noise(-70) + bursts(0.01, 9000, self.places), "mouse", 9000)
        self.assertGreater(in_its_band["stands_out_db"].min(), 20)
        self.assertLess(np.abs(in_its_band["left_dbfs"] - burst_db(0.01)).max(), 0.5)
        thump = self.left_of(noise(-70) + bursts(0.03, 150, self.places), "mouse", 9000)
        self.assertGreater(thump["stands_out_db"].min(), 20)
        self.assertLess(np.abs(thump["left_dbfs"] - burst_db(0.03)).max(), 0.5)

    def test_the_share_that_is_heard_needs_10_db_over_the_floor_and_over_silence(self):
        for floor_db in (-60, None):
            for over_db, share in ((HEARD_OVER_DB - 2, 0), (HEARD_OVER_DB + 2, 1)):
                level = 10 ** (((floor_db or HEARING_DBFS) + over_db) / 20) / np.sqrt(3 / 16)
                # In noise the loudest 5 ms holds the click and the noise.
                left = noise(floor_db) if floor_db else 0
                found = self.left_of(left + bursts(level, 1200, self.places))["stands_out_db"]
                self.assertEqual(np.mean(found > HEARD_OVER_DB), share, (floor_db, over_db))

    def test_two_removers_that_meet_the_limit_are_told_apart(self):
        room, clicks = noise(-55).astype(np.float32), bursts(0.1, 1200, self.places).astype(np.float32)
        turns_all_down, down_to_the_floor = Gain(10 ** (-31 / 20)), Gain(10 ** (-31 / 20))
        down_to_the_floor.leftover = lambda mix, stem, *_: down_to_the_floor.process(room, ON)
        reports = []
        for candidate in (turns_all_down, down_to_the_floor):
            results = []
            for scenario in ("keyboard_only", "keyboard_after_nothing"):
                item = {"name": scenario, "scenario": scenario, "keep_group": "unsorted",
                        "switches": dict.fromkeys(REMOVE, True)}
                results.append(score_example(candidate, item, {"keyboard": room + clicks}))
            reports.append(summarise(results)["keyboard/keyboard_after_nothing"])

        for report in reports:
            self.assertEqual(report["each_click_db"]["share_at_least_20_db"], 1)
        heard, gone = (report["stands_out_db"] for report in reports)
        self.assertGreater(heard["median"], 20)
        self.assertEqual(heard["share_heard"], 1)
        self.assertLess(gone["loudest_tenth"], 4)
        self.assertEqual(gone["share_heard"], 0)

    def test_only_clicks_alone_are_held_against_the_floor(self):
        speech, clicks, _ = talk_with_clicks()
        self.assertNotIn("stands_out_db", score_talk(Gain(1), speech, clicks))

    def test_every_case_of_the_limit_and_all_of_them_together_are_reported(self):
        made_up.data()
        summary = score(Gain(0.5), HELDOUT)["summary"]
        lines = heard_lines(summary)
        self.assertEqual([line.split(":")[0].strip() for line in lines[1:]], [*CLICKS_ALONE, "all of them together"])
        self.assertFalse([line for line in lines if "not scored" in line])
        counts = [summary[key]["stands_out_db"]["count"] for key in CLICKS_ALONE.values()]
        self.assertEqual(summary[ALL_ALONE]["stands_out_db"]["count"], sum(counts))
        self.assertEqual(heard_lines({})[-1], "  all of them together: not scored")

    def test_the_loudest_tenth_is_the_loud_end(self):
        item = {"scenario": "keyboard_only", "keep_group": "unsorted", "switches": dict.fromkeys(REMOVE, True)}
        numbers = {"stands_out_db": [float(db) for db in range(0, 101, 5)], "left_dbfs": [-60.0] * 21}
        summary = summarise([item | {"classes": {"keyboard": numbers}}])
        self.assertEqual(summary[ALL_ALONE], summary["keyboard/keyboard_only"])
        self.assertEqual(heard_lines(summary)[-1], "  all of them together: 50.0 / 90.0 dB over it, "
                         "at -60.0 / -60.0 dBFS, 85.7 % of 21 clicks can be heard")


class Closes(Gain):
    """Lets the room through for a while after the last loud sample, then turns it down by 30 dB."""

    def __init__(self, open_s: float):
        super().__init__(1)
        self.open_s = open_s

    def process(self, wav, switches, state=None):
        closes_at = np.flatnonzero(np.abs(wav) > 0.03)[-1] + int(self.open_s * made_up.RATE_HZ)
        return super().process(np.where(np.arange(len(wav)) < closes_at, wav, wav * 10 ** (-30 / 20)), switches)


class Listener(Gain):
    """Writes down what it hears."""

    def __init__(self):
        super().__init__(1)
        self.histories, self.mixes = [], []

    def listen(self, history, switches):
        self.histories.append((history, switches))
        return {"number": len(self.histories) - 1}

    def process(self, wav, switches, state=None):
        self.mixes.append((wav, switches, state["number"]))
        return super().process(wav, switches)


class RoomAfterTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made_up.data()

    def after_a_tone(self, candidate, hiss=True, holds_room=False) -> list[float]:
        """Lets the room go on after two seconds of a tone, and returns one number per window."""
        tone = 0.1 * np.sin(np.arange(96000) / 7) + noise(-60, 2, seed=1) * holds_room
        return room_after(candidate, tone, noise(-60, 13), holds_room, (True, True, hiss), None)

    def verdict_of(self, on, off=(40.0,) * 5) -> dict:
        rows = [{"kept": kept, "hiss": hiss, "down_db": list(values)}
                for kept in KEPT_BEFORE_ROOM for hiss, values in ((True, on), (False, off)) for _ in range(10)]
        return room_verdict(rows)

    def test_the_room_is_measured_window_by_window_after_the_sound(self):
        self.assertEqual([*ROOM_WINDOWS_S.values()], [(0, 0.2), (0.2, 0.5), (0.5, 1), (1, 2), (8, 10)])
        for open_s, expected_db in ((0.1, (3, 30, 30, 30, 30)), (0.2, (0, 30, 30, 30, 30)), (0.5, (0, 0, 30, 30, 30)),
                                    (1, (0, 0, 0, 30, 30)), (2, (0, 0, 0, 0, 30)), (12, (0, 0, 0, 0, 0))):
            for holds_room in (False, True):
                found = self.after_a_tone(Closes(open_s), holds_room=holds_room)
                np.testing.assert_allclose(found, expected_db, atol=0.3, err_msg=f"{open_s} {holds_room}")

    def test_with_hiss_off_every_change_of_the_room_counts(self):
        for gain in (1.12, 0.88):
            np.testing.assert_allclose(self.after_a_tone(Gain(gain), hiss=False), [-20 * np.log10(0.12)] * 5, atol=0.1)
        self.assertEqual(self.after_a_tone(Gain(1), hiss=False), [CAP_DB] * 5)
        np.testing.assert_allclose(self.after_a_tone(Gain(0), hiss=False), [0] * 5, atol=0.1)

    def test_a_word_ends_where_the_voice_falls_and_a_click_right_after_it(self):
        speech, *_ = talk_with_clicks()
        self.assertEqual(end_of_sound("speech", speech), 352 * FRAME_SAMPLES)
        self.assertEqual(end_of_sound("speech", speech[: 150 * FRAME_SAMPLES]), 150 * FRAME_SAMPLES)
        for name, hz in (("keyboard", 1200), ("mouse", 9000)):
            stem = noise(-60) + bursts(0.1, hz, [1, 4])
            self.assertAlmostEqual(end_of_sound(name, stem) / made_up.RATE_HZ, 4.027, delta=0.006)
            self.assertIsNone(end_of_sound(name, noise(-60)))

    def test_the_room_goes_on_from_the_history_and_his_own_is_not_doubled(self):
        for holds_room in (False, True):
            candidate, heard, room, stem = Gain(1), [], noise(-40, 13), np.zeros(96000)
            candidate.process = lambda wav, *_: heard.append(wav) or wav
            room_after(candidate, stem, room, holds_room, ON, None)
            wav, = heard
            np.testing.assert_allclose(wav[96000:], room[96000 : len(wav)], atol=1e-6)
            np.testing.assert_allclose(wav[:95000], 0 if holds_room else room[:95000], atol=1e-6)
            self.assertGreaterEqual(len(wav), 96000 + 10 * made_up.RATE_HZ + FRAME_SAMPLES)

    def test_the_sound_is_faded_out_and_not_cut(self):
        for holds_room in (False, True):
            candidate, heard = Gain(1), []
            candidate.process = lambda wav, *_: heard.append(wav) or wav
            room_after(candidate, np.full(96000, 0.1), noise(-80, 13), holds_room, ON, None)
            self.assertLess(np.abs(np.diff(heard[0])).max(), 0.002)

    def test_each_sound_goes_on_in_the_next_room_right_where_its_history_stopped(self):
        folder = DATA / "two_rooms"
        shutil.copytree(HELDOUT, folder)
        rooms = [noise(-50, 5, seed).astype(np.float32) for seed in (1, 2)]
        for name, wav in (("room_0", rooms[0]), ("room_1", rooms[1]), ("room_0_for_one", rooms[0])):
            sf.write(folder / HISTORY_FOLDER / f"{name}.wav", wav, made_up.RATE_HZ, subtype="FLOAT")
        candidate = Listener()
        with (mock.patch.object(scorer, "ROOM_HEARD_S", 7),
              mock.patch.object(scorer, "room_after", wraps=room_after) as asked):
            rows = score_room_after(candidate, folder)
        self.assertEqual([row["room"] for row in rows], ["room_0"] * 2 + ["room_1"] * 2 + ["room_0"] * 2)
        for row, call in zip(rows, asked.call_args_list, strict=True):
            room, state = call.args[2], call.args[5]
            whole = np.concatenate([candidate.histories[state["number"]][0], room])
            np.testing.assert_array_equal(whole, np.resize(rooms[int(row["room"][-1])], len(whole)))

    def test_a_bump_of_his_room_is_not_the_end_of_his_last_word(self):
        folder, end = DATA / "a_bump", 5 * made_up.RATE_HZ
        shutil.copytree(HELDOUT_OWNER, folder)
        item = next(item for item in read_manifest(folder) if item["scenario"] == "speech_only")
        speech = 0.1 * np.sin(np.arange(10 * made_up.RATE_HZ) / 7)
        speech[end:] = 0
        whole = speech + noise(-60) + bursts(0.01, 1000, [8])
        for name, wav in (("speech", speech), ("mix", whole)):
            sf.write(folder / item["name"] / f"{name}.wav", wav, made_up.RATE_HZ, subtype="FLOAT")
        with mock.patch.object(scorer, "room_after", wraps=room_after) as asked:
            score_room_after(Gain(1), folder)
        sound = asked.call_args_list[0].args[1]
        # A word goes on for two frames after its last loud one.
        np.testing.assert_array_equal(sound, whole[: end + 2 * FRAME_SAMPLES].astype(np.float32))

    def test_only_the_switch_of_the_sound_that_stays_is_off(self):
        for folder, holds_room in ((HELDOUT, False), (HELDOUT_OWNER, True)):
            candidate = Listener()
            with mock.patch.object(scorer, "room_after", wraps=room_after) as asked:
                rows = score_room_after(candidate, folder)
            self.assertEqual({call.args[3] for call in asked.call_args_list}, {holds_room}, folder.name)
            for row, call in zip(rows, asked.call_args_list, strict=True):
                recording, sound = (sf.read(folder / row["name"] / f"{name}.wav", dtype="float32")[0]
                                    for name in ("mix", row["kept"]))
                end = end_of_sound(row["kept"], sound)
                np.testing.assert_array_equal(call.args[1], recording[:end], row["name"])
            self.assertEqual([(row["kept"], row["hiss"]) for row in rows],
                             [(kept, hiss) for kept in ("speech", "keyboard", "mouse") for hiss in (True, False)])
            expected = [ON, (True, True, False), (False, True, True), (False, True, False), (True, False, True),
                        (True, False, False)]
            self.assertEqual([switches for _, switches, _ in candidate.mixes], expected)
            for _, switches, number in candidate.mixes:
                history, heard_with = candidate.histories[number]
                self.assertEqual(heard_with, switches)
                self.assertEqual(len(history), 60 * made_up.RATE_HZ)
                self.assertGreater(np.abs(history).max(), 0)

    def test_a_room_that_goes_down_late_misses_and_one_that_goes_at_once_meets(self):
        cases = {"at once": ([31.0] * 5, True), "late": ([5.0, 10.0, 20.0, 38.0, 56.0], False),
                 "just enough": ([15.1, 25.1, 25.1, 25.1, 25.1], True)}
        for window in range(5):
            too_little = [16.0, 26.0, 26.0, 26.0, 26.0]
            too_little[window] -= 1.1
            cases[f"too little in {window}"] = too_little, False
        for case, (values, meets) in cases.items():
            found = self.verdict_of(values)
            self.assertEqual((found["hiss_on_meets"], found["hiss_off_meets"]), (meets, True), case)
        found = self.verdict_of([31.0] * 5, [40.0, 40.0, 40.0, 40.0, 10.0])
        self.assertEqual((found["hiss_on_meets"], found["hiss_off_meets"]), (True, False))

    def test_a_worst_tenth_of_the_room_that_stays_misses(self):
        rows = [{"kept": kept, "hiss": hiss, "down_db": [31.0] * 5}
                for kept in KEPT_BEFORE_ROOM for hiss in (True, False) for _ in range(8)]
        self.assertTrue(room_verdict(rows)["hiss_on_meets"])
        rows += [{"kept": "mouse", "hiss": True, "down_db": [31.0, 5.0, 31.0, 31.0, 31.0]}] * 2
        found = room_verdict(rows)
        self.assertGreater(found["numbers"]["after a mouse click, its switch off"]["0.2 to 0.5 s"]["median"], 30)
        self.assertFalse(found["hiss_on_meets"])

    def test_a_sound_nobody_could_score_misses(self):
        rows = [{"kept": kept, "hiss": hiss, "down_db": [31.0] * 5}
                for kept in ("speech", "keyboard") for hiss in (True, False)]
        found = room_verdict(rows)
        self.assertFalse(found["hiss_on_meets"] or found["hiss_off_meets"])
        self.assertIn("  after a mouse click, its switch off: not scored", room_lines(found))

    def test_the_report_holds_every_window_and_calls_its_limits_a_proposal(self):
        report = score(Gain(1), HELDOUT)["room_after"]
        self.assertEqual(len(report["results"]), 6)
        self.assertEqual((report["hiss_on_meets"], report["hiss_off_meets"]), (False, True))
        lines = room_lines(report)
        self.assertIn("proposed", lines[0])
        self.assertIn("not confirmed by the owner", lines[0])
        self.assertIn("with hiss on misses 15 dB down in the first window and 25 dB after it", lines[0])
        self.assertIn("with hiss off meets a change 15 dB below the room", lines[0])
        self.assertEqual(len(lines), 7)
        for line in lines[1:]:
            self.assertEqual([window for window in ROOM_WINDOWS_S if f"{window} " in line], [*ROOM_WINDOWS_S], line)
        self.assertIn("0 to 0.2 s 0.0 / 0.0", lines[1])

    def test_the_program_prints_and_saves_the_room_after_a_sound(self):
        printed = io.StringIO()
        with (mock.patch.object(scorer, "load", return_value=Gain(1)), mock.patch.object(sys, "argv", ["score", "one"]),
              mock.patch.object(scorer, "give_way_to_the_desktop"), redirect_stdout(printed)):
            scorer.main()
        for folder in (HELDOUT, HELDOUT_OWNER):
            report = json.loads((SCORES / f"one.{folder.name}.json").read_text(encoding="utf-8"))
            self.assertIn("\n".join(room_lines(report["room_after"])), printed.getvalue())


class MeasureTest(unittest.TestCase):
    def test_words_and_pauses_are_told_apart(self):
        speech, clicks, is_word = talk_with_clicks()
        numbers = score_talk(Ducker(clicks, np.where(is_word, 0.5, 0.05)), speech, clicks)
        self.assertAlmostEqual(numbers["click_itself_on_words_db"], 6.02, 2)
        self.assertAlmostEqual(numbers["click_itself_between_words_db"], 26.02, 2)

    def test_a_voice_that_dips_with_the_click_counts_only_in_the_whole_effect(self):
        speech, clicks, is_word = talk_with_clicks()
        numbers = score_talk(Ducker(clicks, np.zeros(600)), speech, clicks)
        chosen = np.repeat(~is_word & (np.arange(600) % 3 == 0), FRAME_SAMPLES)
        chosen[-FRAME_SAMPLES:] = False
        expected_db = ratio_db(np.sum(clicks[chosen].astype(float) ** 2), np.sum(speech[chosen].astype(float) ** 2))

        self.assertEqual(numbers["click_itself_between_words_db"], CAP_DB)
        self.assertAlmostEqual(numbers["between_words_db"], expected_db, 1)
        self.assertLess(numbers["between_words_db"], 50)

    def test_hiss_under_speech_is_told_apart_on_words_and_between_them(self):
        speech, _, is_word = talk_with_clicks()
        hiss = noise(-50, 6).astype(np.float32)
        gains = np.repeat(np.where(is_word, 0.9, 0.1), FRAME_SAMPLES).astype(np.float32)
        candidate = Gain(1)
        candidate.process = lambda wav, *_: Gain(1).process((wav - speech) * gains + speech, ON)
        item = {"name": "one", "scenario": "hiss_under_speech", "keep_group": "unsorted",
                "switches": dict.fromkeys(REMOVE, True)}
        result = score_example(candidate, item, {"speech": speech, "hiss": hiss})
        lines = report_lines(summarise([result]))
        self.assertIn("hiss under speech, on words: 0.9 / 0.9 dB down", lines)
        self.assertIn("hiss under speech, between words: 20.0 / 20.0 dB down", lines)
        expected_db = ratio_db(1, (0.81 * 158 + 0.01 * 442) / 600)
        self.assertAlmostEqual(result["classes"]["hiss"]["reduction_db"], expected_db, 1)

    def test_a_network_that_cuts_the_quiet_end_of_every_word_shows(self):
        level_db = np.full(600, -120.0)
        # Three words die away from -20 to -120 dBFS within half a second, over a hiss at -60.
        for start in (50, 250, 450):
            level_db[start : start + 100] = np.r_[np.full(50, -20), np.linspace(-20, -120, 50)]
        tone = np.sqrt(2) * np.sin(2 * np.pi * np.arange(FRAME_SAMPLES) / 48)
        speech = (10 ** (level_db / 20)[:, None] * tone).reshape(-1).astype(np.float32)
        stems = {"speech": speech, "hiss": noise(-60, 6).astype(np.float32)}

        def lines_of(loss_db, scenario="speech_only", hiss=True):
            candidate, is_quiet = Gain(1), np.repeat(level_db < -40, FRAME_SAMPLES)
            candidate.process = lambda wav, *_: Gain(1).process(
                np.where(is_quiet, wav * 10 ** (-loss_db / 20), wav).astype(np.float32), ON)
            item = {"name": "one", "scenario": scenario, "keep_group": "unsorted",
                    "switches": {"keyboard": True, "mouse": True, "hiss": hiss}}
            return report_lines(summarise([score_example(candidate, item, stems)]))

        cut = lines_of(60)
        self.assertTrue(next(line for line in cut if line.startswith("voice: ")).startswith("voice: level 0.0 / 0.0"))
        # Of 100 dB in 50 frames, 12 dB are 6 frames. The hiss gives back a part of a small loss.
        for loss_db, says in ((0, "0.0 % lose over 3 dB, 0.0 % lose over 6 dB of 18 frames"),
                              (5, "100.0 % lose over 3 dB, 0.0 % lose over 6 dB of 18 frames"),
                              (60, "100.0 % lose over 3 dB, 100.0 % lose over 6 dB of 18 frames")):
            line, other = lines_of(loss_db)[-2:]
            self.assertTrue(line.startswith("the ends of words, hiss on: level "), line)
            self.assertTrue(line.endswith(says), line)
            self.assertTrue(other.endswith("not scored"), other)
        self.assertIn("100.0 % lose over 6 dB", lines_of(60, "hiss_under_speech")[-1])
        self.assertTrue(lines_of(60, hiss=False)[-2].endswith("not scored"))

    def test_a_hum_that_never_changes_shows_in_the_whole_output(self):
        speech = {"speech": talk_with_clicks()[0]}
        item = {"name": "one", "scenario": "speech_only", "keep_group": "unsorted",
                "switches": {"keyboard": True, "mouse": True, "hiss": True}}
        clean, hums = (score_example(candidate, item, speech) for candidate in (Gain(1), Hummer(1)))
        self.assertGreater(hums["classes"]["speech"]["si_sdr_db"], 60)
        self.assertEqual(clean["output_si_sdr_db"], CAP_DB)
        self.assertLess(hums["output_si_sdr_db"], 30)

    def test_the_verdict_holds_each_measure_against_20_db(self):
        whole_effect_alone = made_up_results("keyboard_only", "keyboard", [30.0] * 10, "reduction_db")
        self.assertFalse(verdict(summarise(whole_effect_alone))[LIMIT_MEASURE]["median_meets"])
        cases = {"good": ([25.0] * 10, True, True), "worst bad": ([25.0] * 8 + [5.0] * 2, True, False),
                 "bad": ([5.0] * 10, False, False)}
        for measure, numbers in MEASURES.items():
            alone = [*made_up_results("keyboard_only", "keyboard", [30.0] * 10, numbers["alone"]),
                     *made_up_results("mouse_only", "mouse", [30.0] * 10, numbers["alone"]),
                     *made_up_results("mouse_under_speech", "mouse", [30.0] * 10, numbers["between words"])]
            for case, (values, median, worst_tenth) in cases.items():
                between = made_up_results("keyboard_under_speech", "keyboard", values, numbers["between words"])
                found = verdict(summarise([*alone, *between]))[measure]
                self.assertEqual((found["median_meets"], found["worst_tenth_meets"]), (median, worst_tenth), case)

            found = verdict(summarise(alone))[measure]
            self.assertFalse(found["median_meets"] or found["worst_tenth_meets"], "a missing number met the limit")

    def test_the_limit_is_read_against_each_click(self):
        lines = report_lines(summarise([]))
        self.assertEqual(LIMIT_MEASURE, "each click")
        self.assertEqual([line for line in lines if "the limit" in line], [lines[0]])
        self.assertIn(LIMIT_MEASURE, lines[0])

    def test_the_lines_and_the_verdict_about_the_limit_have_not_changed(self):
        results = made_up_results("keyboard_after_room", "keyboard", [5.0, 25.0, 31.0], "each_click_db")
        results += made_up_results("keyboard_only", "keyboard", [30.0], "reduction_db", "click_itself_db")
        summary = summarise(results)
        cases = [f"{title} {when}{hiss}" for hiss in ("", ", hiss off") for title in ("typing", "mouse")
                 for when in ("from a fresh start", "after room", "after speech", "after typing", "after silence")]
        numbers = dict.fromkeys(cases, "not scored") | {
            "typing after room": "25.0 / 9.0, 33.3 % of 3 clicks left in"}
        compared = ("as published before, only to compare, against 20 dB): median misses, worst tenth misses",
                    "  typing alone 30.0 / 30.0, mouse alone not scored, typing between words not scored, "
                    "mouse between words not scored",
                    "  on words, judged by ear: typing not scored, mouse not scored")
        kept = ("voice", "click-like sounds to keep", "the same while typing and clicking", "other sounds to keep",
                *(f"click-like sounds to keep, {when.removeprefix('typing ')}" for when in cases[:5]),
                *(f"{name}, its switch off" for name in ("typing", "mouse", "hiss")))
        self.assertEqual(report_lines(summary), [
            "each click (the limit of 20 dB): median misses, worst tenth misses",
            *(f"  {case}: {says}" for case, says in numbers.items()),
            f"whole effect ({compared[0]}", *compared[1:], f"click itself ({compared[0]}", *compared[1:],
            *(f"{title}: not scored" for title in kept),
            "hiss alone: not scored dB down", "hiss under speech: not scored dB down",
            "hiss under speech, on words: not scored dB down", "hiss under speech, between words: not scored dB down",
            "the ends of words, hiss on: not scored", "the ends of words, hiss on and more hiss under them: not scored",
        ])

        found = verdict(summary)
        self.assertEqual(list(found), ["each click", "whole effect", "click itself"])
        self.assertEqual(list(found["each click"]["numbers"]), cases)
        self.assertEqual(found["each click"]["numbers"]["typing after room"], {
            "count": 3, "median": 25.0, "worst_tenth": 9.0, "share_at_least_20_db": 0.667, "share_left_in": 0.333})

    def test_sounds_to_keep_that_got_lost_are_counted(self):
        changes_db = [0.0, 2.0, -1.0, -2.9, -3.1, -5.9, -6.1, -40.0]
        results = made_up_results("click_like_keep_with_clicks", "keep", changes_db, "level_change_db")
        found = summarise(results)["keep/click_like_keep_with_clicks"]["level_change_db"]
        self.assertEqual((found["share_losing_over_3_db"], found["share_losing_over_6_db"]), (0.5, 0.25))
        self.assertEqual(found["worst"], -40)

    def test_a_clip_with_every_switch_off_does_not_count_as_another_switch_on(self):
        for name, title in (("keyboard", "typing"), ("mouse", "mouse"), ("hiss", "hiss")):
            others_on = tuple(other != name for other in REMOVE)
            numbers = ("level_change_db", "si_sdr_db")
            summary = summarise([*made_up_results("everything", name, [5.0] * 3, *numbers, switches=others_on),
                                 *made_up_results("everything", name, [100.0] * 4, *numbers, switches=ALL_OFF)])
            self.assertEqual(summary[f"{name}/everything"]["si_sdr_db"]["count"], 3)
            self.assertEqual(summary[f"{name}/switched_off"]["si_sdr_db"]["count"], 4)
            line = next(line for line in report_lines(summary) if line.startswith(f"{title}, its switch off"))
            self.assertIn("SI-SDR 5.0 / 5.0", line)

    def test_the_delay_is_measured(self):
        wav = made_up.talk(np.random.default_rng(0), 10)
        self.assertEqual(measure_delay(Gain(1), wav, ON), FRAME_SAMPLES)
        self.assertIsNone(measure_delay(Gain(0), wav, ON))

    def test_a_frame_is_timed_on_one_thread(self):
        threads, candidate = [], Gain(1)
        push = candidate.stream(ON)
        candidate.stream = lambda switches: lambda frame: threads.append(torch.get_num_threads()) or push(frame)
        before = torch.get_num_threads()
        measure_stream(candidate, made_up.talk(np.random.default_rng(0), 2), ON)
        self.assertEqual((set(threads), torch.get_num_threads()), ({1}, before))

    def test_a_look_into_the_future_is_caught(self):
        wav = made_up.talk(np.random.default_rng(0), 10)
        self.assertEqual(look_ahead(Gain(1), wav, ON), 0)
        self.assertGreater(look_ahead(Peeker(1), wav, ON), 0.01)
