"""Scores the weights of a run on the held-out sets."""

import os

# numpy reads this once at import, and a frame is timed on one thread.
os.environ.setdefault("OMP_NUM_THREADS", "1")

import argparse
import json
import time
from collections import defaultdict
from datetime import datetime
from pathlib import Path

import numpy as np
import soundfile as sf
import torch
from scipy.signal import butter, correlate, find_peaks, sosfiltfilt

from classes import REMOVE
from data_prep import RATE_HZ, frame_db
from desktop import claim_the_gpu, give_way_to_the_desktop, the_owner_needs_the_gpu
from load_run import load
from mix import ALL_OFF, ALL_ON, HISTORIES, HISTORY_FOLDER, SCENARIOS, names_of, read_manifest, refuse_a_leak
from net import FRAME_SAMPLES
from paths import HELDOUT, HELDOUT_OWNER, SCORES

CAP_DB = 100.0
CLICK_LIMIT_DB = 20
KEEP_LOSS_DB = (3, 6)
PAUSE_BELOW_PEAK_DB = 40
GUARD_FRAMES = 2
# A part of the clip with less click energy than this holds no click worth scoring.
MIN_CLICK_ENERGY = 1e-5
EXAMPLES_PER_LOOK = 20

# Lowest frequency in Hz and dB above the floor. Below 4 kHz the owner's mouse drowns in the room.
CLICK_BANDS = {"keyboard": (600, 12), "mouse": (4000, 15)}
CLICK_FRAME_SAMPLES = 240
CLICKS_APART_FRAMES = 16
BEFORE_CLICK_SAMPLES, AFTER_CLICK_SAMPLES = 144, 1296
# Between two public clips there is digital silence, that is no floor.
DIGITAL_SILENCE_DB, LOWEST_FLOOR_DB = -100, -80
LEFT_IN_BELOW_DB = 10
# How far the room gets over its quiet moments. A click that is no louder than that is gone.
ROOM_SPREAD_DB = 3
FLOOR_REACH_FRAMES, FEWEST_FLOOR_FRAMES = 200, 20
# Nobody hears what is below this, so digital silence counts as a floor at this level.
HEARING_DBFS = -90
HEARD_OVER_DB = 10
# A word ends in the frames that stand this far over the hiss, soon after a louder one.
WORD_END_OVER_HISS_DB, WORD_END_FRAMES = (8, 20), 24

# A sound that stays ends, and the room goes on. The last window is where the room has settled.
ROOM_WINDOWS_S = {f"{first_s} to {last_s} s": (first_s, last_s)
                  for first_s, last_s in ((0, 0.2), (0.2, 0.5), (0.5, 1), (1, 2), (8, 10))}
KEPT_BEFORE_ROOM = {
    "speech": ("speech_only", "after speech"),
    "keyboard": ("keyboard_only", "after a key, its switch off"),
    "mouse": ("mouse_only", "after a mouse click, its switch off"),
}
ROOM_HEARD_S, ROOM_GOES_ON_S = 60, 10
SOUND_FADE_SAMPLES = 240
# The owner hasn't confirmed these. A sound may smear a little into the first window.
ROOM_FIRST_LIMIT_DB, ROOM_LIMIT_DB, ROOM_CHANGE_LIMIT_DB = 15, 25, 15

# Two ways to say how far a click went down. The README tells them apart.
MEASURES = {
    "whole effect": {
        "alone": "reduction_db", "between words": "between_words_db", "on words": "on_words_db"},
    "click itself": {
        "alone": "click_itself_db", "between words": "click_itself_between_words_db",
        "on words": "click_itself_on_words_db"},
}
# The owner's limit is for clicks alone, whatever the network heard before them.
LIMIT_MEASURE = "each click"
AFTER = {"from a fresh start": "nothing"} | {f"after {history}": history for history in HISTORIES}
CLICKS_ALONE = {f"{title} {when}": f"{name}/{name}_after_{history}"
                for title, name in (("typing", "keyboard"), ("mouse", "mouse")) for when, history in AFTER.items()}
# The owner runs it with hiss off, so the limit holds there as well.
CLICKS_ALONE |= {f"{title}, hiss off": key.replace("after_nothing", "only") if "nothing" in key else f"{key}_hiss_off"
                 for title, key in CLICKS_ALONE.items()}
ALL_ALONE = "every click alone"
# The numbers that were published before that. Between words the owner judges by ear now.
RULED = {
    "typing alone": ("keyboard/keyboard_only", "alone"),
    "mouse alone": ("mouse/mouse_only", "alone"),
    "typing between words": ("keyboard/keyboard_under_speech", "between words"),
    "mouse between words": ("mouse/mouse_under_speech", "between words"),
}
LOST = "keep/click_like_keep_with_clicks"
KEPT = {
    "voice": "speech", "click-like sounds to keep": "keep/click_like_keep",
    "the same while typing and clicking": LOST, "other sounds to keep": "keep/keep_other",
} | {f"click-like sounds to keep, {when}": f"keep/keep_after_{history}" for when, history in AFTER.items()}

# The level of a whole clip hides it when the quiet end of every word is cut.
WORD_ENDS = {"the ends of words, hiss on": "speech_only",
             "the ends of words, hiss on and more hiss under them": "hiss_under_speech"}


def energy(wav: np.ndarray) -> float:
    return float(np.sum(wav.astype(np.float64) ** 2))


def ratio_db(top: float, bottom: float) -> float:
    if top <= 0:
        return -CAP_DB
    if bottom <= 0:
        return CAP_DB
    return float(np.clip(10 * np.log10(top / bottom), -CAP_DB, CAP_DB))


def si_sdr_db(estimate: np.ndarray, reference: np.ndarray) -> float:
    estimate = estimate.astype(np.float64)
    reference = reference.astype(np.float64)
    if energy(reference) == 0:
        return -CAP_DB
    scaled = reference * np.dot(estimate, reference) / energy(reference)
    return ratio_db(energy(scaled), energy(estimate - scaled))


def run(candidate, wav: np.ndarray, switches, state: dict | None = None) -> np.ndarray:
    out = candidate.process(wav.astype(np.float32), switches, state)
    if out.shape != wav.shape or not np.isfinite(out).all():
        raise SystemExit(f"{candidate.name}: shape {out.shape} for {wav.shape}, or not finite")
    return out


def frame_energy(wav: np.ndarray) -> np.ndarray:
    whole = wav[: len(wav) // FRAME_SAMPLES * FRAME_SAMPLES].astype(np.float64)
    return (whole.reshape(-1, FRAME_SAMPLES) ** 2).sum(1)


def find_words(speech: np.ndarray) -> np.ndarray:
    """Tells for each 10 ms frame of the clean speech whether it belongs to a word."""
    voice = frame_energy(speech)
    is_voice = voice > voice.max() * 10 ** (-PAUSE_BELOW_PEAK_DB / 10)
    # A click smears over its neighbours, so a pause has to be one on both sides too.
    return np.convolve(is_voice, np.ones(2 * GUARD_FRAMES + 1), "same") > 0


def reductions(names: dict, stem: np.ndarray, left: np.ndarray, is_word: np.ndarray | None) -> dict:
    """Returns how far 'left' is below the stem: as a whole, on words and between them."""
    found = {names["alone"]: ratio_db(energy(stem), energy(left))}
    if is_word is None:
        return found

    before, after = frame_energy(stem), frame_energy(left)
    is_word = is_word[: len(before)]
    for place, chosen in (("on words", is_word), ("between words", ~is_word)):
        if before[chosen].sum() > MIN_CLICK_ENERGY:
            found[names[place]] = ratio_db(before[chosen].sum(), after[chosen].sum())
    return found


def find_clicks(band: np.ndarray, above_floor_db: float) -> np.ndarray:
    """Returns where each click starts in the clean sound of its class, in samples."""
    levels = frame_db(band, CLICK_FRAME_SAMPLES)
    sounding = levels[levels > DIGITAL_SILENCE_DB]
    if not len(sounding):
        return np.zeros(0, int)
    floor_db = max(float(np.percentile(sounding, 20)), LOWEST_FLOOR_DB)
    return find_peaks(levels, floor_db + above_floor_db, distance=CLICKS_APART_FRAMES)[0] * CLICK_FRAME_SAMPLES


def room_energy(wav: np.ndarray) -> float:
    """Returns the most the room can put into the time of one click."""
    size = BEFORE_CLICK_SAMPLES + AFTER_CLICK_SAMPLES
    parts = (wav[: len(wav) // size * size].astype(np.float64) ** 2).reshape(-1, size).sum(1)
    return float(np.percentile(parts, 20)) * 10 ** (ROOM_SPREAD_DB / 10)


def find_each_click(name: str, stem: np.ndarray, left: np.ndarray) -> tuple[tuple, np.ndarray]:
    """Returns before and after, whole and in the band of the class, and where its clicks start."""
    lowest_hz, above_floor_db = CLICK_BANDS[name]
    highpass = butter(4, lowest_hz, "highpass", fs=RATE_HZ, output="sos")
    band, band_left = sosfiltfilt(highpass, stem), sosfiltfilt(highpass, left)
    return ((stem, left), (band, band_left)), find_clicks(band, above_floor_db)


def each_click_db(sounds: tuple, starts: np.ndarray, room_stays: bool) -> list[float]:
    """Returns how far every single click went down, as a whole or in its band, whichever is less."""
    parts = [slice(max(at - BEFORE_CLICK_SAMPLES, 0), at + AFTER_CLICK_SAMPLES) for at in starts]
    found = []
    # The room hides a quiet click in the whole sound, and the band misses the thump of a key.
    for before, after in sounds:
        room = room_energy(before) if room_stays else 0
        found.append([ratio_db(energy(before[part]), energy(after[part]) - room) for part in parts])
    return [min(pair) for pair in zip(*found, strict=True)]


def what_is_left(sounds: tuple, starts: np.ndarray) -> dict[str, list[float]]:
    """Returns how far each click stands over the cleaned sound around it, and how loud it is."""
    clicks = [slice(max(at - BEFORE_CLICK_SAMPLES, 0) // CLICK_FRAME_SAMPLES,
                    (at + AFTER_CLICK_SAMPLES) // CLICK_FRAME_SAMPLES + 1) for at in starts]
    # Between two public clips there never was a floor, silence the remover made is one.
    is_floor = frame_db(sounds[0][0], CLICK_FRAME_SAMPLES) > DIGITAL_SILENCE_DB
    for click in clicks:
        is_floor[click] = False

    found = []
    for _, left in sounds:
        levels = frame_db(left, CLICK_FRAME_SAMPLES)
        pairs = []
        for click in clicks:
            near = slice(max(click.start - FLOOR_REACH_FRAMES, 0), click.stop + FLOOR_REACH_FRAMES)
            around, floor_db = levels[near][is_floor[near]], HEARING_DBFS
            if len(around) >= FEWEST_FLOOR_FRAMES:
                floor_db = max(np.percentile(around, 20), HEARING_DBFS)
            level_db = levels[click].max()
            pairs.append((float(max(level_db, HEARING_DBFS) - floor_db), float(level_db)))
        found.append(pairs)

    # A click is heard where it stands out more, so its level is taken from there too.
    loudest = [max(pair) for pair in zip(*found, strict=True)]
    return {"stands_out_db": [over_db for over_db, _ in loudest], "left_dbfs": [level_db for _, level_db in loudest]}


def word_ends_db(speech: np.ndarray, hiss: np.ndarray, left: np.ndarray) -> list[float]:
    """Returns how the level of each frame changed in which a word dies away into the hiss."""
    voice_db, hiss_db, left_db = (frame_db(wav, FRAME_SAMPLES) for wav in (speech, hiss, left))
    # Under his voice the hiss stem lacks a part of his room, so its louder frames count.
    over_db, (lowest_db, highest_db) = voice_db - np.percentile(hiss_db, 80), WORD_END_OVER_HISS_DB
    frames = np.arange(len(over_db))
    last_loud = np.maximum.accumulate(np.where(over_db > highest_db, frames, -len(frames)))
    is_end = (over_db >= lowest_db) & (over_db <= highest_db) & (frames - last_loud <= WORD_END_FRAMES)
    return (left_db - voice_db)[is_end].tolist()


def score_example(candidate, item: dict, stems: dict[str, np.ndarray], state: dict | None = None) -> dict:
    """Asks what each stem still does to the output, by running the mix with and without it."""
    late = candidate.delay_samples
    switches = tuple(item["switches"][name] for name in REMOVE)
    mix = sum(stems.values())
    out = run(candidate, mix, switches, state)
    is_word = find_words(stems["speech"]) if "speech" in stems else None

    classes = {}
    for name, stem in stems.items():
        share = (out - run(candidate, mix - stem, switches, state))[late:]
        whole, stem = stem, stem[: len(stem) - late]
        if not item["switches"].get(name):
            classes[name] = {"level_change_db": ratio_db(energy(share), energy(stem)),
                             "si_sdr_db": si_sdr_db(share, stem)}
        elif name == "hiss":
            classes[name] = reductions(MEASURES["whole effect"], stem, share, is_word)
        else:
            alone = candidate.leftover(mix, whole, switches, state)[late:]
            classes[name] = reductions(MEASURES["whole effect"], stem, share, is_word)
            classes[name] |= reductions(MEASURES["click itself"], stem, alone, is_word)
            clicks = find_each_click(name, stem, alone)
            classes[name]["each_click_db"] = each_click_db(*clicks, not item["switches"]["hiss"])
            if f"{name}/{item['scenario']}" in CLICKS_ALONE.values():
                classes[name] |= what_is_left(*clicks)

    if set(stems) == {"speech", "hiss"} and item["switches"]["hiss"]:
        heard = (stem[: len(mix) - late] for stem in (stems["speech"], stems["hiss"]))
        classes["speech"]["word_ends_db"] = word_ends_db(*heard, out[late:])

    kept = [stem for name, stem in stems.items() if not item["switches"].get(name)]
    result = {key: item[key] for key in ("name", "scenario", "keep_group", "switches")} | {"classes": classes}
    if kept:
        # The differences above can't see a sound the remover adds every time, this can.
        result["output_si_sdr_db"] = si_sdr_db(out[late:], sum(kept)[: len(mix) - late])
    return result


def score_examples(candidate, examples) -> list[dict]:
    """Takes what an example is, its stems and its history. Each history is heard once."""
    states, results = {}, []
    for item, stems, history in examples:
        switches = tuple(item["switches"][name] for name in REMOVE)
        key = item.get("history"), switches
        if history is not None and key not in states:
            states[key] = candidate.listen(history, switches)
        results.append(score_example(candidate, item, stems, states.get(key)))
    return results


def end_of_sound(name: str, stem: np.ndarray) -> int | None:
    """Returns where the last word or click is over, in samples. The room in it goes on."""
    if name == "speech":
        falls = np.flatnonzero(np.diff(find_words(stem).astype(int)) == -1)
        return int(falls[-1] + 1) * FRAME_SAMPLES if len(falls) else len(stem)

    starts = find_each_click(name, stem, stem)[1]
    return min(int(starts[-1]) + AFTER_CLICK_SAMPLES, len(stem)) if len(starts) else None


def room_after(candidate, sound: np.ndarray, room: np.ndarray, holds_room: bool, switches, state) -> list[float]:
    """Returns how far the room is down in each window, or with hiss off its change."""
    end, late = len(sound), candidate.delay_samples
    room = room[: end + ROOM_GOES_ON_S * RATE_HZ + late]
    fade = np.clip((end - np.arange(len(room))) / SOUND_FADE_SAMPLES, 0, 1)
    # The owner's takes hold his room already, a second one under them would be too loud.
    mix = room * (1 - fade) if holds_room else room.copy()
    mix[:end] += sound * fade[:end]

    out, room = run(candidate, mix, switches, state)[late:], room[: len(room) - late]
    left = out if switches[-1] else out - room
    parts = [slice(end + int(first_s * RATE_HZ), end + int(last_s * RATE_HZ))
             for first_s, last_s in ROOM_WINDOWS_S.values()]
    return [ratio_db(energy(room[part]), energy(left[part])) for part in parts]


def score_room_after(candidate, folder: Path) -> list[dict]:
    """Ends each sound that stays, and lets the room of a history go on behind it."""
    paths = sorted((folder / HISTORY_FOLDER).glob("room_?.wav"))
    kept_in = {scenario: kept for kept, (scenario, _) in KEPT_BEFORE_ROOM.items()}
    items = [item for item in read_manifest(folder) if paths and item["scenario"] in kept_in]
    states, rows = {}, []
    for number, item in enumerate(while_the_gpu_is_free(items, folder)):
        kept, path = kept_in[item["scenario"]], paths[number % len(paths)]
        # The mix holds his room, and a bump in that would pass for the end of a word.
        sound, stem = (sf.read(folder / item["name"] / f"{name}.wav", dtype="float32")[0] for name in ("mix", kept))
        end = end_of_sound(kept, stem)
        if end is None:
            continue
        heard = ROOM_HEARD_S * RATE_HZ
        samples = heard + len(sound) + ROOM_GOES_ON_S * RATE_HZ + candidate.delay_samples
        room = np.resize(sf.read(path, dtype="float32")[0], samples)
        holds_room = all("/owner_" in clip for clip in names_of(item["clips"]))
        for hiss in (True, False):
            switches = tuple(hiss if name == "hiss" else name != kept for name in REMOVE)
            if (path, switches) not in states:
                states[path, switches] = candidate.listen(room[:heard], switches)
            down_db = room_after(candidate, sound[:end], room[heard:], holds_room, switches, states[path, switches])
            rows.append({"name": item["name"], "room": path.stem, "kept": kept, "hiss": hiss, "down_db": down_db})
    return rows


def room_verdict(rows: list[dict]) -> dict:
    """Holds every worst tenth against the proposed limits. A missing number misses."""
    later = len(ROOM_WINDOWS_S) - 1
    limits_db = {"hiss_on": [ROOM_FIRST_LIMIT_DB] + [ROOM_LIMIT_DB] * later,
                 "hiss_off": [ROOM_CHANGE_LIMIT_DB] * (1 + later)}
    found = {"proposed_limits_db": limits_db, "numbers": {}}
    for hiss, case in ((True, "hiss_on"), (False, "hiss_off")):
        is_met = []
        for kept, (_, title) in KEPT_BEFORE_ROOM.items():
            values = [row["down_db"] for row in rows if (row["kept"], row["hiss"]) == (kept, hiss)]
            numbers = {window: describe("room_down_db", list(column))
                       for window, column in zip(ROOM_WINDOWS_S, zip(*values, strict=True))}
            found["numbers"][title if hiss else f"{title}, hiss off"] = numbers
            is_met += [numbers != {}, *(row["worst_tenth"] >= limit_db for row, limit_db in
                                        zip(numbers.values(), limits_db[case]))]
        found[f"{case}_meets"] = all(is_met)
    return found


def describe(number: str, values: list[float]) -> dict:
    values = np.array(values)
    found = {"count": len(values), "median": float(np.median(values))}
    if number in ("stands_out_db", "left_dbfs"):
        found["loudest_tenth"] = float(np.percentile(values, 90))
        if number == "stands_out_db":
            found["share_heard"] = float(np.mean(values > HEARD_OVER_DB))
        return {name: round(value, 3) for name, value in found.items()}

    found["worst_tenth"] = float(np.percentile(values, 10))
    if number in ("level_change_db", "word_ends_db"):
        found["worst"] = float(values.min())
        for loss_db in KEEP_LOSS_DB:
            found[f"share_losing_over_{loss_db}_db"] = float(np.mean(values < -loss_db))
    elif number != "si_sdr_db":
        found[f"share_at_least_{CLICK_LIMIT_DB}_db"] = float(np.mean(values >= CLICK_LIMIT_DB))
        found["share_left_in"] = float(np.mean(values < LEFT_IN_BELOW_DB))
    return {name: round(value, 3) for name, value in found.items()}


def summarise(results: list[dict]) -> dict:
    """Gathers the numbers per class, per class and scenario, and per group of sounds to keep."""
    table = defaultdict(lambda: defaultdict(list))
    for result in results:
        # The switches of 'everything' are drawn, so now and then all three are off.
        scenario = result["scenario"] if any(result["switches"].values()) else "switched_off"
        if "output_si_sdr_db" in result:
            table[f"output/{scenario}"]["si_sdr_db"].append(result["output_si_sdr_db"])
        for name, numbers in result["classes"].items():
            keys = [name, f"{name}/{scenario}"]
            if name == "keep":
                keys.append(f"keep/{result['keep_group']}")
            if "stands_out_db" in numbers:
                keys.append(ALL_ALONE)
            for key in keys:
                for number, value in numbers.items():
                    table[key][number] += value if isinstance(value, list) else [value]

    return {key: {number: describe(number, values) for number, values in numbers.items() if values}
            for key, numbers in sorted(table.items())}


def verdict(summary: dict) -> dict:
    """Holds every measure against the limit. A missing number misses it."""
    numbers_of = {LIMIT_MEASURE: {title: summary.get(key, {}).get("each_click_db")
                                  for title, key in CLICKS_ALONE.items()}}
    for measure, names in MEASURES.items():
        numbers_of[measure] = {title: summary.get(key, {}).get(names[place]) for title, (key, place) in RULED.items()}

    found = {}
    for measure, numbers in numbers_of.items():
        found[measure] = {"numbers": numbers}
        for point in ("median", "worst_tenth"):
            found[measure][f"{point}_meets"] = all(
                row is not None and row[point] >= CLICK_LIMIT_DB for row in numbers.values())
    return found


def cell(numbers: dict | None) -> str:
    return f"{numbers['median']:z.1f} / {numbers['worst_tenth']:z.1f}" if numbers else "not scored"


def click_cell(numbers: dict | None) -> str:
    if not numbers:
        return "not scored"
    return f"{cell(numbers)}, {100 * numbers['share_left_in']:.1f} % of {numbers['count']} clicks left in"


def level_cell(numbers: dict) -> str:
    level = numbers.get("level_change_db")
    if not level:
        return "not scored"
    return (f"level {cell(level)}, SI-SDR {cell(numbers['si_sdr_db'])}, {loss_cell(level)}, "
            f"the worst {level['worst']:z.1f} dB")


def loss_cell(level: dict) -> str:
    return ", ".join(f"{100 * level[f'share_losing_over_{loss_db}_db']:.1f} % lose over {loss_db} dB"
                     for loss_db in KEEP_LOSS_DB)


def report_lines(summary: dict) -> list[str]:
    """Says it for a person. Every pair is median / worst tenth."""
    lines = []
    for measure, found in verdict(summary).items():
        says = {point: "meets" if found[f"{point}_meets"] else "misses" for point in ("median", "worst_tenth")}
        role = "the limit of" if measure == LIMIT_MEASURE else "as published before, only to compare, against"
        lines.append(f"{measure} ({role} {CLICK_LIMIT_DB} dB): median {says['median']}, "
                     f"worst tenth {says['worst_tenth']}")
        if measure == LIMIT_MEASURE:
            lines += [f"  {title}: {click_cell(row)}" for title, row in found["numbers"].items()]
            continue
        lines.append("  " + ", ".join(f"{title} {cell(row)}" for title, row in found["numbers"].items()))
        lines.append("  on words, judged by ear: " + ", ".join(
            f"{title} {cell(summary.get(f'{name}/{name}_under_speech', {}).get(MEASURES[measure]['on words']))}"
            for title, name in (("typing", "keyboard"), ("mouse", "mouse"))))

    lines += [f"{title}: {level_cell(summary.get(key, {}))}" for title, key in KEPT.items()]
    lines += [f"{title}, its switch off: {level_cell(summary.get(f'{name}/everything', {}))}"
              for title, name in (("typing", "keyboard"), ("mouse", "mouse"), ("hiss", "hiss"))]
    lines += [f"{title}: {cell(summary.get(f'hiss/{key}', {}).get(number))} dB down" for title, key, number in (
        ("hiss alone", "hiss_only", "reduction_db"), ("hiss under speech", "hiss_under_speech", "reduction_db"),
        ("hiss under speech, on words", "hiss_under_speech", "on_words_db"),
        ("hiss under speech, between words", "hiss_under_speech", "between_words_db"))]
    for title, scenario in WORD_ENDS.items():
        ends = summary.get(f"speech/{scenario}", {}).get("word_ends_db")
        lines.append(f"{title}: " + (f"level {cell(ends)}, {loss_cell(ends)} of {ends['count']} frames" if ends else
                                     "not scored"))
    return lines


def heard_lines(summary: dict) -> list[str]:
    """Says how much of the clicks alone can still be heard. The owner sets no limit yet."""
    lines = [f"what is left of each click over what is left around it (no limit yet, median / loudest tenth, "
             f"heard is more than {HEARD_OVER_DB} dB):"]
    for title, key in (CLICKS_ALONE | {"all of them together": ALL_ALONE}).items():
        over, level = (summary.get(key, {}).get(number) for number in ("stands_out_db", "left_dbfs"))
        lines.append(f"  {title}: not scored" if not over else
                     f"  {title}: {over['median']:z.1f} / {over['loudest_tenth']:z.1f} dB over it, "
                     f"at {level['median']:.1f} / {level['loudest_tenth']:.1f} dBFS, "
                     f"{100 * over['share_heard']:.1f} % of {over['count']} clicks can be heard")
    return lines


def room_lines(found: dict) -> list[str]:
    """Says how the room behaves after a sound that stays. Every pair is median / worst tenth."""
    on, off = ("meets" if found[f"{case}_meets"] else "misses" for case in ("hiss_on", "hiss_off"))
    lines = ["the room after a sound that stays (proposed limits for the worst tenth, not confirmed by the owner): "
             f"with hiss on {on} {ROOM_FIRST_LIMIT_DB} dB down in the first window and {ROOM_LIMIT_DB} dB after it, "
             f"with hiss off {off} a change {ROOM_CHANGE_LIMIT_DB} dB below the room"]
    for title, numbers in found["numbers"].items():
        lines.append(f"  {title}: " + (", ".join(
            f"{window} {cell(row)}" for window, row in numbers.items()) or "not scored"))
    return lines


def missing_lines(missing: list[str]) -> list[str]:
    """Says for each scenario that was not scored which class has no clips."""
    needs = {name: {*plan.stems, *HISTORIES.get(plan.history, ())} for name, plan in SCENARIOS.items()}
    present = set().union(*(needs[name] for name in SCENARIOS if name not in missing))
    lines = []
    for name in missing:
        lacking = " and ".join(sorted(needs[name] - present))
        why = f"The set has no clips of {lacking}" if lacking else "No other clips are left for its history"
        lines.append(f"MISSING: {name}. {why}")
    return lines


def talking_clip(folder: Path) -> np.ndarray:
    """Returns a held-out talking clip, or noise when the set has none."""
    paths = sorted(folder.glob("speech_only_*/mix.wav"))
    if paths:
        return sf.read(paths[0], dtype="float32")[0]
    return np.random.default_rng(0).normal(0, 0.05, 480_000).astype(np.float32)


def measure_delay(candidate, wav: np.ndarray, switches) -> int | None:
    out = run(candidate, wav, switches)
    lags = correlate(out, wav, "full", "fft")[len(wav) - 1 :][:9600]
    lag = int(np.argmax(np.abs(lags)))
    match = float(abs(lags[lag]) / (np.sqrt(energy(out) * energy(wav)) + 1e-12))

    return lag if match > 0.3 else None


def look_ahead(candidate, wav: np.ndarray, switches) -> float:
    """Replaces the sound after 3 s and returns how much changed before that."""
    cut = 300 * FRAME_SAMPLES
    other = wav.copy()
    other[cut:] = np.random.default_rng(1).normal(0, 0.1, len(wav) - cut)
    before = run(candidate, wav, switches)[:cut]
    after = run(candidate, other, switches)[:cut]
    return float(np.abs(before - after).max())


def measure_stream(candidate, wav: np.ndarray, switches) -> dict:
    """Times single frames on one thread, and checks that frames give the same as the whole."""
    push = candidate.stream(switches)
    frames = wav[: len(wav) // FRAME_SAMPLES * FRAME_SAMPLES].reshape(-1, FRAME_SAMPLES).copy()
    out, cost_ms = np.zeros_like(frames), []
    threads = torch.get_num_threads()
    torch.set_num_threads(1)
    for index, frame in enumerate(frames):
        start = time.perf_counter_ns()
        out[index] = push(frame)
        cost_ms.append((time.perf_counter_ns() - start) / 1e6)
    torch.set_num_threads(threads)

    whole = run(candidate, frames.reshape(-1), switches)
    return {"median_ms": round(float(np.median(cost_ms[100:])), 4),
            "p99_ms": round(float(np.percentile(cost_ms[100:], 99)), 4),
            "max_difference_to_whole": float(np.abs(out.reshape(-1) - whole).max())}


def while_the_gpu_is_free(items: list[dict], folder: Path):
    for index, item in enumerate(items):
        if index % EXAMPLES_PER_LOOK == 0 and torch.cuda.is_initialized() and the_owner_needs_the_gpu():
            raise SystemExit(f"stopped, the owner needs the GPU. No score of {folder.name} was written")
        yield item


def read_examples(folder: Path):
    for item in while_the_gpu_is_free(read_manifest(folder), folder):
        stems = {name: sf.read(folder / item["name"] / f"{name}.wav", dtype="float32")[0]
                 for name in item["stems"]}
        history = None
        if "history" in item:
            history = sf.read(folder / HISTORY_FOLDER / f"{item['history']}.wav", dtype="float32")[0]
        yield item, stems, history


def score(candidate, folder: Path) -> dict:
    refuse_a_leak(folder)
    results = score_examples(candidate, read_examples(folder))
    summary, wav = summarise(results), talking_clip(folder)
    scored = {result["scenario"] for result in results}
    rooms = score_room_after(candidate, folder)

    return {
        "name": candidate.name, "set": folder.name, "when": datetime.now().strftime("%Y-%m-%d %H:%M"),
        "examples": len(results), "missing": [name for name in SCENARIOS if name not in scored],
        "parameter_count": candidate.parameter_count,
        "delay_samples": {"reported": candidate.delay_samples,
                          "switches_off": measure_delay(candidate, wav, ALL_OFF),
                          "switches_on": measure_delay(candidate, wav, ALL_ON)},
        "change_before_a_future_edit": look_ahead(candidate, wav, ALL_ON),
        "stream": measure_stream(candidate, wav, ALL_ON),
        "limit_measure": LIMIT_MEASURE, "verdict": verdict(summary), "summary": summary, "results": results,
        "room_after": room_verdict(rooms) | {"results": rooms},
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that holds best.pt")
    parser.add_argument("--gpu", action="store_true", help="run the network on the GPU, which has to be free")
    args = parser.parse_args()

    give_way_to_the_desktop()
    torch.set_num_threads(4)
    candidate = load(args.run)
    if args.gpu:
        claim_the_gpu()
        candidate.net.cuda()
    SCORES.mkdir(parents=True, exist_ok=True)
    for folder in (HELDOUT, HELDOUT_OWNER):
        if not folder.exists():
            print(f"no {folder.name} yet")
            continue
        report = score(candidate, folder)
        path = SCORES / f"{args.run}.{folder.name}.json"
        path.write_text(json.dumps(report, indent=1), encoding="utf-8")
        print(f"\n{path}, {report['examples']} examples, median / worst tenth in dB")
        print(*report_lines(report["summary"]), *heard_lines(report["summary"]), *room_lines(report["room_after"]),
              sep="\n")
        print(*missing_lines(report["missing"]), sep="\n")
        for key in ("delay_samples", "change_before_a_future_edit", "stream"):
            print(f"{key}: {report[key]}")


if __name__ == "__main__":
    main()
