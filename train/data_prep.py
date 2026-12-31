"""Sorts, splits and cleans the raw clips and the owner's recordings into data/clips."""

import csv
import json
import math
import os
import random
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
import soundfile as sf
import soxr
from scipy.ndimage import maximum_filter, maximum_filter1d, uniform_filter, uniform_filter1d
from scipy.signal import butter, istft, sosfilt, stft

from classes import CLICK_LIKE_GROUPS, OWNER_LABELS, TEST_ONLY_LABEL, classify
from paths import CLIP_LIST, CLIPS, DATA, ESC50, FSD50K, RECORDINGS, SPLIT_LIST, VCTK

RATE_HZ = 48000
SEED = 20261226
# The chain has the same filter in front of the remover.
HIGHPASS = butter(2, 80, "highpass", fs=RATE_HZ, output="sos")

MIN_CLICK_SNR_DB = 25
MAX_HISS_SPREAD_DB = 6
MIN_HISS_S = 2
MIN_OWNER_EVENT_DB = 10
PIECE_S = 10

# A take's quietest tenth is his room. A sound has more power, over so many bins and frames.
ROOM_SHARE_PERCENT, SOUND_OVER_ROOM, SOUND_SPAN = 10, 2, (15, 3)
# A frame with sound in fewer bins, and less power over the room, holds nothing but room.
FEWEST_SOUND_BINS, LOUD_OVER_ROOM = 0.08, 10
FRAMES_BEFORE_SOUND, FRAMES_AFTER_SOUND = 10, 20

FIELDS = ["path", "without_room", "class", "group", "split", "source", "source_id", "duration_s", "snr_db",
          "recorded_gain"]


def read_table(path: Path) -> list[dict]:
    with open(path, newline="", encoding="utf-8") as file:
        return list(csv.DictReader(file))


def list_fsd50k() -> list[dict]:
    rows = []
    for part in ("dev", "eval"):
        meta = FSD50K / "FSD50K.metadata"
        info = json.loads((meta / f"{part}_clips_info_FSD50K.json").read_text(encoding="utf-8"))
        wider = {row["fname"]: set(row["labels"].split(","))
                 for row in read_table(meta / "collection" / f"collection_{part}.csv")}
        for row in read_table(FSD50K / "FSD50K.ground_truth" / f"{part}.csv"):
            clip_id = row["fname"]
            labels = set(row["labels"].split(",")) | wider.get(clip_id, set())
            words = " ".join([info[clip_id]["title"], *info[clip_id]["tags"]])
            found = classify(clip_id, labels, words)
            if found:
                rows.append({
                    "raw": str(FSD50K / f"FSD50K.{part}_audio" / f"{clip_id}.wav"),
                    "class": found[0], "group": found[1], "source": "fsd50k",
                    "source_id": clip_id, "split": row.get("split", "test"),
                })
    return rows


def split_groups(groups: list[str], val_share: float, test_share: float) -> dict[str, str]:
    order = sorted(set(groups))
    random.Random(SEED).shuffle(order)
    tests = round(len(order) * test_share)
    vals = round(len(order) * val_share)
    names = ["test"] * tests + ["val"] * vals + ["train"] * (len(order) - tests - vals)
    return dict(zip(order, names, strict=True))


def list_esc50(taken_ids: set[str]) -> list[dict]:
    files = sorted(ESC50.rglob("*-31.wav"))
    # Two takes with the same Freesound id are cut from one recording.
    recordings = {file: file.name.split("-")[1] for file in files}
    splits = split_groups([*recordings.values()], 0.15, 0.3)
    return [
        {"raw": str(file), "class": "mouse", "group": "mouse", "source": "esc50",
         "source_id": recording, "split": splits[recording]}
        for file, recording in recordings.items() if recording not in taken_ids
    ]


def list_vctk() -> list[dict]:
    files = sorted(VCTK.rglob("*_mic1.flac"))
    splits = split_groups([file.parent.name for file in files], 0.08, 0.15)
    return [
        {"path": file.relative_to(DATA).as_posix(), "class": "speech", "group": "speech", "source": "vctk",
         "source_id": file.parent.name, "split": splits[file.parent.name],
         "duration_s": f"{sf.info(file).duration:.2f}", "snr_db": ""}
        for file in files
    ]


def split_recordings(names: list[str], known: dict[str, str]) -> dict[str, str]:
    """Gives every new recording a side, and never moves one that has a side already."""
    splits = dict(known)
    for label in (*OWNER_LABELS, TEST_ONLY_LABEL):
        takes = sorted(name for name in names if name.startswith(f"{label}/"))
        wanted = {"test": max(1, round(len(takes) * 0.2)) if len(takes) > 1 else 0,
                  "val": round(len(takes) * 0.1)}
        if label == TEST_ONLY_LABEL:
            wanted = {"test": len(takes)}

        new = [name for name in takes if name not in splits]
        random.Random(SEED).shuffle(new)
        for name in new:
            have = Counter(splits.get(take) for take in takes)
            splits[name] = next((side for side, count in wanted.items() if have[side] < count), "train")
    return splits


def cut(name: str, split: str) -> list[dict]:
    """Lists the pieces of one recording. They all go to the side of the whole recording."""
    label = name.split("/")[0]
    path = RECORDINGS / name
    return [
        {"raw": str(path), "start_s": start_s, "class": OWNER_LABELS[label], "group": f"owner_{label}",
         "source": "owner", "source_id": name, "split": split}
        for start_s in range(0, math.ceil(sf.info(path).duration), PIECE_S)
    ]


def list_recordings() -> list[dict]:
    names = [f"{label}/{path.name}" for label in (*OWNER_LABELS, TEST_ONLY_LABEL)
             for path in sorted((RECORDINGS / label).glob("*.wav"))]
    if not names:
        print(f"no recordings of the owner in {RECORDINGS}")
        return []

    known = json.loads(SPLIT_LIST.read_text(encoding="utf-8")) if SPLIT_LIST.exists() else {}
    splits = split_recordings(names, known)
    SPLIT_LIST.write_text(json.dumps(splits, indent=1) + "\n", encoding="utf-8")
    for name in names:
        print(f"{splits[name]:5} {name}")
    for label in {name.split("/")[0] for name in names}:
        if not any(splits[name] == "test" for name in names if name.startswith(f"{label}/")):
            print(f"{label} has one recording, so nothing of it is held out. Record another one")

    return [piece for name in names if not name.startswith(TEST_ONLY_LABEL) for piece in cut(name, splits[name])]


def read_mono(row: dict) -> np.ndarray:
    rate_hz = sf.info(row["raw"]).samplerate
    frames = PIECE_S * rate_hz if "start_s" in row else -1
    wav, _ = sf.read(row["raw"], start=row.get("start_s", 0) * rate_hz, frames=frames, dtype="float32",
                     always_2d=True)
    wav = wav.mean(axis=1)
    return wav if rate_hz == RATE_HZ else soxr.resample(wav, rate_hz, RATE_HZ, "HQ")


def frame_db(wav: np.ndarray, frame_samples: int) -> np.ndarray:
    frames = wav[: len(wav) // frame_samples * frame_samples].reshape(-1, frame_samples)
    return 10 * np.log10(np.mean(frames**2, axis=1) + 1e-12)


def without_room(take: np.ndarray) -> np.ndarray:
    """Takes the room out of a whole take, by the sound of its quietest tenth."""
    # A rumble the chain filters out anyway would pass for a sound.
    heard, spectra = (stft(wav, nperseg=960)[2] for wav in (sosfilt(HIGHPASS, take), take))
    power = np.abs(heard) ** 2 + 1e-20
    loudness = uniform_filter1d(np.log(power).mean(0), 3)
    room = power[:, loudness <= np.percentile(loudness, ROOM_SHARE_PERCENT)].mean(1, keepdims=True)
    over_room = power / room

    is_sound = uniform_filter(over_room, SOUND_SPAN) > SOUND_OVER_ROOM
    has_sound = (is_sound.mean(0) > FEWEST_SOUND_BINS) | (power.sum(0) > LOUD_OVER_ROOM * room.sum())
    # Word ends and breaths are quiet, so we hold on for longer after a sound than before it.
    held = maximum_filter1d(has_sound, FRAMES_BEFORE_SOUND + 1 + FRAMES_AFTER_SOUND,
                            origin=(FRAMES_AFTER_SOUND - FRAMES_BEFORE_SOUND) // 2)
    gains = 1 - 1 / np.maximum(uniform_filter(over_room, 3), 1)
    gains *= uniform_filter(maximum_filter(is_sound, (9, 3)).astype(float), 3)
    gains *= uniform_filter1d(held.astype(float), 5)

    return istft(spectra * gains, nperseg=960)[1][: len(take)].astype(np.float32)


def is_steady(wav: np.ndarray) -> bool:
    slow = frame_db(wav, 4800)
    return len(wav) >= MIN_HISS_S * RATE_HZ and np.ptp(np.percentile(slow, [5, 95])) <= MAX_HISS_SPREAD_DB


def trim(wav: np.ndarray, levels: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    loud = np.flatnonzero(levels > levels.max() - 45)
    first, last = max(loud[0] - 2, 0), min(loud[-1] + 3, len(levels))
    return wav[first * 480 : last * 480], levels[first:last]


def is_noisy(row: dict, levels: np.ndarray, snr_db: float) -> bool:
    needs_snr = row["class"] in ("keyboard", "mouse") or row["group"] in CLICK_LIKE_GROUPS
    # A short clip is all event, it has no floor to measure.
    return row["source"] != "owner" and needs_snr and len(levels) > 50 and snr_db < MIN_CLICK_SNR_DB


def clean_clip(row: dict) -> tuple[dict, str]:
    """Writes one clean clip, or returns why it's left out."""
    raw, twin = read_mono(row), None
    if row["source"] == "owner" and row["class"] != "hiss":
        # A piece can be all talk, the whole take has a pause somewhere.
        whole = without_room(read_mono({"raw": row["raw"]}))
        twin = whole[row["start_s"] * RATE_HZ :][: len(raw)]
    wav = sosfilt(HIGHPASS, raw).astype(np.float32)
    peak = float(np.abs(wav).max(initial=0))
    if len(wav) < RATE_HZ // 20 or peak < 1e-4:
        return row, "silent or too short"
    # Times this, the clip is as loud as it was recorded.
    recorded_gain = 2 * peak
    wav /= recorded_gain

    levels = frame_db(wav, 480)
    snr_db = 0.0
    if row["class"] == "hiss":
        if not is_steady(wav):
            return row, "not steady"
    elif row["source"] == "owner" and levels.max() - np.percentile(levels, 10) < MIN_OWNER_EVENT_DB:
        return row, "nothing happens in it"
    elif row["class"] == "speech":
        # The mixer filters and levels speech itself, VCTK comes to it raw as well.
        wav, recorded_gain = raw, 1
    else:
        if twin is not None:
            twin, _ = trim(sosfilt(HIGHPASS, twin).astype(np.float32) / recorded_gain, levels)
        wav, levels = trim(wav, levels)
        snr_db = float(levels.max() - np.percentile(levels, 10))
        if is_noisy(row, levels, snr_db):
            return row, "noise floor too high"

    name = f"{row['source']}_{Path(row['raw']).stem}_{row.get('start_s', 0):05}"
    found = {"path": write_clip(row["class"], name, wav), "duration_s": f"{len(wav) / RATE_HZ:.2f}",
             "snr_db": f"{snr_db:.1f}", "recorded_gain": f"{recorded_gain:.6g}"}
    if twin is not None:
        found["without_room"] = write_clip(row["class"], f"{name}_without_room", twin)
    return row | found, ""


def write_clip(folder: str, name: str, wav: np.ndarray) -> str:
    """Writes one clip with its ends faded, and returns its path in the data folder."""
    fade = np.minimum(np.arange(len(wav)) / 96, 1).astype(np.float32)
    target = CLIPS / folder / f"{name}.wav"
    sf.write(target, wav * fade * fade[::-1], RATE_HZ, subtype="PCM_16")
    return target.relative_to(DATA).as_posix()


def print_counts(kept: list[dict], dropped: Counter) -> None:
    counts = Counter((row["class"], row["group"], row["source"], row["split"]) for row in kept)
    for key in sorted(counts):
        print(*key, counts[key])
    for key in sorted(dropped):
        print("left out:", *key, dropped[key])


def main() -> None:
    fsd = list_fsd50k()
    rows = fsd + list_esc50({row["source_id"] for row in fsd}) + list_recordings()
    for name in {row["class"] for row in rows}:
        (CLIPS / name).mkdir(parents=True, exist_ok=True)

    with ProcessPoolExecutor(min(4, os.cpu_count() or 1)) as pool:
        cleaned = list(pool.map(clean_clip, rows, chunksize=16))
    kept = [row for row, reason in cleaned if not reason] + list_vctk()
    dropped = Counter((row["class"], row["split"], reason) for row, reason in cleaned if reason)

    CLIP_LIST.parent.mkdir(parents=True, exist_ok=True)
    with open(CLIP_LIST, "w", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, FIELDS, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(sorted(kept, key=lambda row: row["path"]))
    print_counts(kept, dropped)


if __name__ == "__main__":
    main()
