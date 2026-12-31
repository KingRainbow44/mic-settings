"""Makes a tiny copy of every data source out of noise, in the shape the real ones have."""

import csv
import json
from functools import cache
from unittest import mock

import numpy as np
import soundfile as sf

import data_prep
import mix
from paths import ESC50, FSD50K, HELDOUT, HELDOUT_OWNER, RECORDINGS, VCTK

RATE_HZ = 48000
TAKES = {"typing": 3, "mouse": 2, "room": 2, "speech": 2, "keep": 2, "speech_typing_test": 1}


def clicks(rng, seconds: float, rate_hz: int = RATE_HZ) -> np.ndarray:
    wav = rng.normal(0, 1e-4, int(seconds * rate_hz))
    burst = np.exp(-np.arange(400) / 60)
    for at in range(rate_hz // 5, len(wav) - 400, rate_hz // 3):
        wav[at : at + 400] += 0.4 * rng.normal(0, 1, 400) * burst
    return wav.clip(-1, 1).astype(np.float32)


def talk(rng, seconds: float) -> np.ndarray:
    """Returns noise in words of half a second, with a quiet floor between them."""
    wav = rng.normal(0, 0.05, int(seconds * RATE_HZ)).astype(np.float32)
    is_pause = np.arange(len(wav)) // (RATE_HZ // 2) % 2 == 1
    return np.where(is_pause, wav * 1e-3, wav)


def fan(rng, seconds: float) -> np.ndarray:
    return rng.normal(0, 0.02, int(seconds * RATE_HZ)).astype(np.float32)


def his_room(rng, seconds: float) -> np.ndarray:
    """Returns the room at the level it has in the made-up clicks."""
    return rng.normal(0, 1e-4, int(seconds * RATE_HZ)).astype(np.float32)


def write_table(path, rows: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, rows[0])
        writer.writeheader()
        writer.writerows(rows)


def write_fsd50k(rng) -> None:
    kinds = {"Computer_keyboard": clicks, "Mechanical_fan": fan, "Knock": clicks, "Chewing_and_mastication": clicks}
    for part, splits in (("dev", ("train", "val")), ("eval", ("test",))):
        rows, info = [], {}
        (FSD50K / f"FSD50K.{part}_audio").mkdir(parents=True)
        # Enough typing for a clip and for a history without it.
        labels = [*kinds, *["Computer_keyboard"] * 3]
        for number, (split, label) in enumerate((split, label) for split in splits for label in labels):
            clip_id = f"{part == 'dev':d}00{number}"
            sf.write(FSD50K / f"FSD50K.{part}_audio" / f"{clip_id}.wav", kinds[label](rng, 3), RATE_HZ)
            rows.append({"fname": clip_id, "labels": label, "split": split})
            info[clip_id] = {"title": "a sound", "tags": []}
        if part == "eval":
            rows = [{"fname": row["fname"], "labels": row["labels"]} for row in rows]
        write_table(FSD50K / "FSD50K.ground_truth" / f"{part}.csv", rows)
        write_table(FSD50K / "FSD50K.metadata" / "collection" / f"collection_{part}.csv", rows)
        path = FSD50K / "FSD50K.metadata" / f"{part}_clips_info_FSD50K.json"
        path.write_text(json.dumps(info), encoding="utf-8")


def write_esc50(rng) -> None:
    ESC50.mkdir(parents=True)
    for number in range(10):
        sf.write(ESC50 / f"1-{7000 + number}-A-31.wav", clicks(rng, 3, 44100), 44100)


def write_vctk(rng) -> None:
    for speaker in range(12):
        folder = VCTK / f"p{speaker}"
        folder.mkdir(parents=True)
        sf.write(folder / f"p{speaker}_001_mic1.flac", talk(rng, 3), RATE_HZ)


def record(label: str, day: int, seconds: float = 25) -> str:
    """Writes a recording like 'mic-settings record' does, returns its name in the split."""
    rng = np.random.default_rng([day, len(label)])
    make = {"room": his_room, "speech": talk, "speech_typing_test": talk}.get(label, clicks)
    path = RECORDINGS / label / f"{label}_2026-01-{day:02}_12-00-00.wav"
    path.parent.mkdir(parents=True, exist_ok=True)
    sf.write(path, make(rng, seconds), RATE_HZ, subtype="FLOAT")
    return f"{label}/{path.name}"


@cache
def data() -> None:
    """Makes the sources once, then prepares them with the real scripts."""
    rng = np.random.default_rng(0)
    write_fsd50k(rng)
    write_esc50(rng)
    write_vctk(rng)
    for label, count in TAKES.items():
        for day in range(1, count + 1):
            record(label, day)

    data_prep.main()
    counts = dict.fromkeys(mix.SCENARIOS, 1)
    with mock.patch.object(mix, "HISTORY_S", 2):
        mix.write_heldout(HELDOUT, mix.Mixer("test", ("public",)), counts)
        mix.write_heldout(HELDOUT_OWNER, mix.Mixer("test", ("owner",)), counts)
