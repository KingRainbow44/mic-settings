"""Mixes clips into examples, and writes the fixed held-out sets with every stem."""

import json
import shutil
from collections import defaultdict
from copy import copy
from pathlib import Path
from typing import NamedTuple

import numpy as np
import soundfile as sf
import soxr
from scipy.signal import fftconvolve, sosfilt

from classes import CLICK_LIKE_GROUPS, KEEP_GROUPS, REMOVE
from data_prep import HIGHPASS, PIECE_S, RATE_HZ, frame_db, read_table
from paths import CLIP_LIST, DATA, HELDOUT, HELDOUT_OWNER

# The order of the switches is the order of REMOVE, and of the last three stems.
STEMS = ("speech", "keep", *REMOVE)
HELDOUT_SEED = 480
EXAMPLE_S = 10
HISTORY_S = 120
HISTORIES_PER_KIND = 5
HISTORY_FOLDER = "histories"
# How often the owner's takes are played at his level when the public clips are there as well.
AS_RECORDED_ODDS = 1 / 3

SPEECH_RMS_DB = (-34, -18)
KEEP_PEAK_DB = (-32, -6)
CLICK_PEAK_DB = (-42, -12)
HISS_RMS_DB = (-62, -38)

ALL_ON = (True, True, True)
CLICKS_ON = (True, True, False)
ALL_OFF = (False, False, False)

GROUPS_OF = {
    "click_like": CLICK_LIKE_GROUPS,
    "other": tuple(name for name in KEEP_GROUPS if name not in CLICK_LIKE_GROUPS),
    "all": tuple(KEEP_GROUPS),
}


class Scenario(NamedTuple):
    count: int
    stems: tuple[str, ...]
    switches: tuple[bool, ...] | None  # None draws them.
    keep: str | None = None
    piece: str | None = None  # Another scenario whose very sounds it takes.
    history: str | None = None  # What the network hears before the example.


# What each history is made of.
HISTORIES = {"room": ("hiss",), "speech": ("speech",), "typing": ("keyboard",), "silence": ()}
# The place in this list is part of the seed, so a new scenario goes to the end.
SCENARIOS = {
    "speech_only": Scenario(30, ("speech",), ALL_ON),
    "keyboard_only": Scenario(25, ("keyboard",), CLICKS_ON),
    "mouse_only": Scenario(25, ("mouse",), CLICKS_ON),
    "hiss_only": Scenario(25, ("hiss",), ALL_ON),
    "hiss_under_speech": Scenario(25, ("speech", "hiss"), ALL_ON),
    "keep_other": Scenario(30, ("keep",), ALL_ON, "other"),
    "keyboard_under_speech": Scenario(50, ("speech", "keyboard"), CLICKS_ON),
    "mouse_under_speech": Scenario(40, ("speech", "mouse"), CLICKS_ON),
    "click_like_keep": Scenario(50, ("keep",), CLICKS_ON, "click_like"),
    "click_like_keep_with_clicks": Scenario(40, ("keep", "keyboard", "mouse"), CLICKS_ON, "click_like"),
    "switched_off": Scenario(30, ("speech", "keyboard", "mouse", "hiss"), ALL_OFF),
    "everything": Scenario(30, STEMS, None, "all"),
}
SCENARIOS |= {
    f"{name}_after_{history or 'nothing'}": SCENARIOS[piece]._replace(
        count=25, switches=ALL_ON, piece=piece, history=history)
    for history in (None, *HISTORIES)
    for name, piece in (("keyboard", "keyboard_only"), ("mouse", "mouse_only"), ("keep", "click_like_keep"))
}
# How the owner runs it. Fresh and with hiss off is what keyboard_only and mouse_only are.
SCENARIOS |= {f"{name}_after_{history}_hiss_off": SCENARIOS[f"{name}_after_{history}"]._replace(switches=CLICKS_ON)
              for history in HISTORIES for name in ("keyboard", "mouse")}


def db_to_linear(level_db: float) -> float:
    return 10 ** (level_db / 20)


def read_clips() -> list[dict]:
    return read_table(CLIP_LIST)


def random_mic_ir(rng: np.random.Generator) -> np.ndarray:
    size = 2048
    freqs = np.fft.rfftfreq(size, 1 / RATE_HZ)
    knots_hz = [60, 200, 800, 3000, 8000, 20000]
    knots_db = rng.uniform(-1, 1, 6) * [5, 3, 2, 3, 5, 8]
    curve = np.interp(np.log(freqs + 1), np.log(knots_hz), knots_db) * np.log(10) / 20

    # Minimum phase, or the filter would ring before each click.
    cepstrum = np.fft.irfft(curve)
    cepstrum[1 : size // 2] *= 2
    cepstrum[size // 2 + 1 :] = 0
    return np.fft.irfft(np.exp(np.fft.rfft(cepstrum)))[: size // 2].astype(np.float32)


def random_decay_s(rng: np.random.Generator) -> float:
    return rng.uniform(0.08, 0.35) if rng.random() < 0.5 else 0.0


def random_room_ir(rng: np.random.Generator, decay_s: float) -> np.ndarray:
    size = int(decay_s * RATE_HZ)
    start = int(rng.uniform(0.002, 0.01) * RATE_HZ)
    tail = rng.standard_normal(size) * 10 ** (-3 * np.arange(size) / size)
    tail[:start] = 0
    tail *= db_to_linear(rng.uniform(-25, -10)) / np.sqrt(np.sum(tail**2))
    tail[0] = 1
    return tail.astype(np.float32)


class Mixer:
    def __init__(self, split: str, origins: tuple[str, ...] = ("public", "owner")):
        self.is_train = split == "train"
        self.as_recorded_odds = 1 if origins == ("owner",) else AS_RECORDED_ODDS
        self.pools = defaultdict(lambda: defaultdict(list))
        self.speakers = defaultdict(lambda: defaultdict(list))
        for row in read_clips():
            origin = "owner" if row["source"] == "owner" else "public"
            if row["split"] != split or origin not in origins:
                continue
            self.pools[row["class"]][origin].append(row)
            if row["class"] == "speech":
                self.speakers[origin]["owner" if origin == "owner" else row["source_id"]].append(row)

    def without(self, clips: set[str]) -> "Mixer":
        """Returns a mixer that never plays these clips."""
        other = copy(self)
        other.pools, other.speakers = (defaultdict(dict) for _ in range(2))
        for ours, left in ((self.pools, other.pools), (self.speakers, other.speakers)):
            for name, lists in ours.items():
                for key, rows in lists.items():
                    if kept := [row for row in rows if row["path"] not in clips]:
                        left[name][key] = kept
        return other

    def has(self, *names: str) -> bool:
        return all(self.pools[name] for name in names)

    def pick(self, rng, name: str, groups: tuple[str, ...] | None = None) -> dict:
        """Draws the owner's recordings as often as all public ones together."""
        pool = self.pools[name]
        origins = sorted(pool)
        rows = pool[origins[rng.integers(len(origins))]]
        if groups:
            rows = [row for row in rows if row["group"] in groups] or rows
        return rows[rng.integers(len(rows))]

    def read(self, rng, row: dict, longest_s: float) -> np.ndarray:
        path = DATA / sound_path(row)
        info = sf.info(path)
        frames = min(info.frames, int(longest_s * RATE_HZ))
        start = int(rng.integers(info.frames - frames + 1))
        wav, _ = sf.read(path, start=start, frames=frames, dtype="float32")
        fade = np.minimum(np.arange(len(wav)) / 240, 1).astype(np.float32)

        return wav * fade * fade[::-1]

    def vary_speed(self, rng, wav: np.ndarray) -> np.ndarray:
        # Keep and remove clips both get this, or its artefacts would give the class away.
        if not self.is_train or rng.random() < 0.3:
            return wav
        return soxr.resample(wav, RATE_HZ * rng.uniform(0.85, 1.18), RATE_HZ, "MQ")

    def speech(self, rng, samples: int, used: list) -> np.ndarray:
        origins = sorted(self.speakers)
        voices = self.speakers[origins[rng.integers(len(origins))]]
        names = sorted(voices)
        rows = voices[names[rng.integers(len(names))]]
        out = np.zeros(samples, np.float32)
        at = -int(rng.uniform(0, 1.5) * RATE_HZ)
        while at < samples:
            row = rows[rng.integers(len(rows))]
            used.append(row["path"])
            wav = sosfilt(HIGHPASS, self.read(rng, row, 12)).astype(np.float32)
            add_at(out, wav, at)
            at += len(wav) + int(rng.uniform(0, 0.4) * RATE_HZ)

        levels = frame_db(out, 480)
        rms_db = 10 * np.log10(np.mean(10 ** (levels[levels > levels.max() - 30] / 10)) + 1e-12)
        return out * db_to_linear(rng.uniform(*SPEECH_RMS_DB) - rms_db)

    def clicks(self, rng, name: str, samples: int, used: list) -> np.ndarray:
        out = np.zeros(samples, np.float32)
        row = self.pick(rng, name)
        at = int(rng.uniform(0, 0.7) * RATE_HZ)
        while at < samples:
            used.append(row["path"])
            wav = self.vary_speed(rng, self.read(rng, row, 8))
            add_at(out, wav, at)
            at += len(wav) + int(rng.uniform(0.05, 1.2) * RATE_HZ)
            if rng.random() < 0.3:
                row = self.pick(rng, name)

        return out * db_to_linear(rng.uniform(*CLICK_PEAK_DB)) / (np.abs(out).max() + 1e-9)

    def keep(self, rng, samples: int, used: list, groups: tuple[str, ...] | None) -> np.ndarray:
        out = np.zeros(samples, np.float32)
        for _ in range(rng.integers(1, 2 + samples // (3 * RATE_HZ))):
            row = self.pick(rng, "keep", groups)
            used.append(row["path"])
            wav = self.vary_speed(rng, self.read(rng, row, 3))
            add_at(out, wav * rng.uniform(0.4, 1), int(rng.integers(max(samples - len(wav), 1))))

        return out * db_to_linear(rng.uniform(*KEEP_PEAK_DB)) / (np.abs(out).max() + 1e-9)

    def hiss(self, rng, samples: int, used: list) -> np.ndarray:
        if rng.random() < 0.5 or not self.has("hiss"):
            used.append("synthetic")
            out = coloured_noise(rng, samples)
        else:
            row = self.pick(rng, "hiss")
            used.append(row["path"])
            clip, _ = sf.read(DATA / row["path"], dtype="float32")
            out = looped(rng, clip[480:-480], samples)

        return out * db_to_linear(rng.uniform(*HISS_RMS_DB)) / (np.sqrt(np.mean(out**2)) + 1e-9)

    def recorded(self, rng, name: str, samples: int, used: list) -> tuple[np.ndarray, np.ndarray]:
        """Plays the owner's takes from some point on, without his room and with it."""
        rows = self.pools[name]["owner"]
        (sound, whole), at = np.zeros((2, samples), np.float32), -int(rng.integers(PIECE_S * RATE_HZ // 2))
        while at < samples:
            first = int(rng.integers(len(rows)))
            for row in rows[first:]:
                if row["source_id"] != rows[first]["source_id"] or at >= samples:
                    break
                used.append(row["path"])
                for out, path in ((sound, sound_path(row)), (whole, row["path"])):
                    wav, _ = sf.read(DATA / path, dtype="float32")
                    add_at(out, wav * np.float32(row["recorded_gain"]), at)
                at += len(wav)

        if name == "speech":
            sound, whole = (sosfilt(HIGHPASS, wav).astype(np.float32) for wav in (sound, whole))
        return sound, whole

    def take(self, rng, name: str, samples: int, used: list, groups, mic_ir, decay_s) -> tuple:
        """Returns the sound of one class. The owner's at his level also comes with his room."""
        if self.pools[name].get("owner") and rng.random() < self.as_recorded_odds:
            return self.recorded(rng, name, samples, used)

        if name == "speech":
            wav = self.speech(rng, samples, used)
        elif name == "keep":
            wav = self.keep(rng, samples, used, groups)
        elif name == "hiss":
            wav = self.hiss(rng, samples, used)
        else:
            wav = self.clicks(rng, name, samples, used)
        ir = fftconvolve(mic_ir, random_room_ir(rng, decay_s)) if decay_s else mic_ir
        return fftconvolve(wav, ir)[:samples], None

    def example(self, rng, parts, samples: int, groups=None) -> tuple[np.ndarray, dict]:
        """Returns all five stems, and for each one the clips it was made of."""
        return self.example_and_room(rng, parts, samples, groups)[:2]

    def example_and_room(self, rng, parts, samples: int, groups=None) -> tuple[np.ndarray, dict, np.ndarray]:
        """Also returns how much of each stem is the room the owner recorded with it."""
        mic_ir, decay_s = random_mic_ir(rng), random_decay_s(rng)
        stems, rooms = np.zeros((2, len(STEMS), samples), np.float32)
        used = {}
        for name in parts:
            clips, kind = used.setdefault(name, []), STEMS.index(name)
            sound, whole = self.take(rng, name, samples, clips, groups, mic_ir, decay_s)
            stems[kind] = sound if whole is None else whole
            rooms[kind] = stems[kind] - sound

        peak = np.abs(stems.sum(0)).max()
        if peak > 0.98:
            stems *= 0.98 / peak
            rooms *= 0.98 / peak
        return stems, used, rooms


def sound_path(row: dict) -> str:
    """Returns where a clip lies without his room. Public clips and the room have one file."""
    return row["without_room"] or row["path"]


def coloured_noise(rng, samples: int) -> np.ndarray:
    spectrum = np.fft.rfft(rng.standard_normal(samples))
    freqs = np.fft.rfftfreq(samples, 1 / RATE_HZ)
    spectrum *= np.maximum(freqs, 40) ** (-rng.uniform(0, 1.2))
    out = np.fft.irfft(spectrum, samples)
    out /= np.sqrt(np.mean(out**2))
    if rng.random() < 0.4:
        time_s = np.arange(samples) / RATE_HZ
        mains_hz = rng.choice([50, 60])
        for harmonic in range(2, 9):
            level = rng.uniform(0, 0.5) / harmonic
            out += level * np.sin(2 * np.pi * (mains_hz * harmonic * time_s + rng.random()))
    return sosfilt(HIGHPASS, out).astype(np.float32)


def looped(rng, clip: np.ndarray, samples: int) -> np.ndarray:
    overlap = min(4800, len(clip) // 4)
    ramp = np.sin(np.linspace(0, np.pi / 2, overlap, dtype=np.float32))
    clip[:overlap] *= ramp
    clip[-overlap:] *= ramp[::-1]
    out = np.zeros(samples, np.float32)
    # We start past the first fade, a fan is already running.
    at = -int(rng.integers(overlap, len(clip) - overlap))
    while at < samples:
        add_at(out, clip, at)
        at += len(clip) - overlap
    return out


def add_at(out: np.ndarray, wav: np.ndarray, at: int) -> None:
    first = max(at, 0)
    last = min(at + len(wav), len(out))
    if last > first:
        out[first:last] += wav[first - at : last - at]


def target_of(stems, switches):
    """Sums the stems whose switch is off. Works on numpy and on batched torch tensors."""
    kept = stems[..., :2, :].sum(-2)
    removable = stems[..., 2:, :] * (1 - switches[..., :, None])

    return kept + removable.sum(-2)


def give_room_to_hiss(stems: np.ndarray, rooms: np.ndarray, switches) -> np.ndarray:
    """With hiss on, moves the owner's room out of the sounds that stay. The mix does not change."""
    if not switches[-1]:
        return stems
    moved = rooms * np.array([True, True, *np.logical_not(switches)])[:, None]
    stems = stems - moved
    stems[-1] += moved.sum(0)
    return stems


def names_of(used: dict[str, list[str]]) -> set[str]:
    return {clip for clips in used.values() for clip in clips} - {"synthetic"}


def make_history(mixer: Mixer, seed: int, kind: str, number: int) -> tuple[np.ndarray, list[str]]:
    # Far past the last scenario, or an example would share this seed.
    rng = np.random.default_rng([seed, 1000 + list(HISTORIES).index(kind), number])
    stems, used = mixer.example(rng, HISTORIES[kind], HISTORY_S * RATE_HZ)
    return stems.sum(0), [clip for clips in used.values() for clip in clips]


def history_for(histories: dict, mixer: Mixer, seed: int, kind: str, number: int, item: dict) -> tuple | None:
    """Returns the shared history of this number, or one of its own if a sound of the item is in that."""
    key, scored = (kind, number), names_of(item["clips"])
    if key not in histories:
        histories[key] = f"{kind}_{number}", *make_history(mixer, seed, *key)
    if not scored & set(histories[key][-1]):
        return histories[key]

    key, others = (*key, frozenset(scored)), mixer.without(scored)
    if key not in histories and others.has(*HISTORIES[kind]):
        histories[key] = f"{kind}_{number}_for_{item['name']}", *make_history(others, seed, kind, number)
    return histories.get(key)


def make_examples(mixer: Mixer, seed: int, counts: dict[str, int]):
    """Yields what an example is, its stems and its history, the same ones for the same seed."""
    histories = {}
    present = {row["group"] for rows in mixer.pools["keep"].values() for row in rows}
    for scenario, count in counts.items():
        plan = SCENARIOS[scenario]
        needs = {*plan.stems, *HISTORIES.get(plan.history, ())}
        if lacking := sorted(name for name in needs if not mixer.has(name)):
            print(f"missing, no clips of {' and '.join(lacking)} for {scenario}")
            continue
        groups = [name for name in GROUPS_OF.get(plan.keep, ()) if name in present]
        for number in range(count):
            rng = np.random.default_rng([seed, list(SCENARIOS).index(plan.piece or scenario), number])
            # One keep group per example, so each group gets a score of its own.
            group = groups[number % len(groups)] if groups else None
            stems, used, rooms = mixer.example_and_room(
                rng, plan.stems, EXAMPLE_S * RATE_HZ, (group,) if group else None)
            switches = plan.switches or tuple(bool(on) for on in rng.random(3) < 0.5)
            stems = give_room_to_hiss(stems, rooms, switches)
            has_hiss = "hiss" in plan.stems or stems[-1].any()
            item = {
                "name": f"{scenario}_{number:03}", "scenario": scenario,
                "stems": [name for name in STEMS if name in plan.stems or name == "hiss" and has_hiss],
                "switches": dict(zip(REMOVE, switches, strict=True)), "keep_group": group or "unsorted",
                "clips": used,
            }
            history = None
            if plan.history:
                found = history_for(histories, mixer, seed, plan.history, number % HISTORIES_PER_KIND, item)
                if found is None:
                    print("missing, no other clips for the history of", item["name"])
                    continue
                item["history"], history, item["clips"]["history"] = found
            yield item, {name: stems[STEMS.index(name)] for name in item["stems"]}, history


def write_heldout(folder: Path, mixer: Mixer, counts: dict[str, int]) -> None:
    shutil.rmtree(folder, ignore_errors=True)
    (folder / HISTORY_FOLDER).mkdir(parents=True)
    manifest = []
    for item, stems, history in make_examples(mixer, HELDOUT_SEED, counts):
        if history is not None and not (path := folder / HISTORY_FOLDER / f"{item['history']}.wav").exists():
            sf.write(path, history, RATE_HZ, subtype="FLOAT")
        (folder / item["name"]).mkdir()
        for name, wav in (stems | {"mix": sum(stems.values())}).items():
            sf.write(folder / item["name"] / f"{name}.wav", wav, RATE_HZ, subtype="FLOAT")
        manifest.append(item)
    (folder / "manifest.json").write_text(json.dumps(manifest, indent=1), encoding="utf-8")
    print(f"{folder}: {len(manifest)} examples")


def read_manifest(folder: Path) -> list[dict]:
    return json.loads((folder / "manifest.json").read_text(encoding="utf-8"))


def refuse_a_leak(folder: Path) -> None:
    """Stops when a clip of a held-out set, or another piece of its recording, is in training."""
    rows = read_clips()
    recording_of = {row["path"]: (row["source"], row["source_id"]) for row in rows}
    seen = {recording_of[row["path"]] for row in rows if row["split"] != "test"}
    for item in read_manifest(folder):
        for clip in names_of(item["clips"]):
            if recording_of.get(clip) in seen | {None}:
                raise SystemExit(f"{folder.name}/{item['name']}: {clip} is not held out, run mix.py again")


def main() -> None:
    counts = {name: scenario.count for name, scenario in SCENARIOS.items()}
    write_heldout(HELDOUT, Mixer("test", ("public",)), counts)
    owner = Mixer("test", ("owner",))
    if any(owner.pools.values()):
        write_heldout(HELDOUT_OWNER, owner, counts)


if __name__ == "__main__":
    main()
