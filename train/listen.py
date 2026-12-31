"""Writes pairs to listen to, input next to output."""

import argparse
import shutil
from pathlib import Path

import numpy as np
import soundfile as sf
from scipy.signal import sosfilt

from classes import REMOVE, TEST_ONLY_LABEL
from data_prep import HIGHPASS, RATE_HZ, read_mono
from load_run import load
from mix import CLICKS_ON, HISTORY_S, read_manifest
from paths import HELDOUT, HELDOUT_OWNER, RECORDINGS, RUNS

# Always the first ones of a scenario, so nobody picked the nice ones.
PICKED = (
    "keyboard_under_speech_000", "keyboard_under_speech_001", "keyboard_under_speech_002",
    "mouse_under_speech_000", "keyboard_only_000", "hiss_under_speech_000", "click_like_keep_000",
    "click_like_keep_001", "click_like_keep_with_clicks_000", "keep_other_000", "speech_only_000",
)


def write_pair(candidate, wav: np.ndarray, switches, folder: Path, name: str, state: dict | None = None) -> None:
    out = candidate.process(wav, switches, state)
    # Shifted back by our own delay, so both files line up when you switch between them.
    late = candidate.delay_samples
    for kind, samples in (("in", wav[:-late]), ("out", out[late:])):
        sf.write(folder / f"{name}_{kind}.wav", samples, RATE_HZ, subtype="PCM_24")
    print(folder / f"{name}_out.wav")


def write_heldout_pairs(candidate, heldout: Path, folder: Path) -> None:
    switches_of = {item["name"]: item["switches"] for item in read_manifest(heldout)}
    folder.mkdir(parents=True)
    for number, name in enumerate(PICKED, 1):
        if name in switches_of:
            wav, _ = sf.read(heldout / name / "mix.wav", dtype="float32")
            switches = tuple(switches_of[name][key] for key in REMOVE)
            write_pair(candidate, wav, switches, folder, f"{number:02}_{name}")


def read_takes(label: str) -> dict[str, np.ndarray]:
    return {path.stem: sosfilt(HIGHPASS, read_mono({"raw": path})).astype(np.float32)
            for path in sorted((RECORDINGS / label).glob("*.wav"))}


def write_owner_pairs(candidate, folder: Path) -> None:
    """Nobody can score these, there is no clean version of them."""
    rooms, state = read_takes("room"), None
    if rooms:
        # The app has heard his room for a long time before he says a word.
        room = np.resize(max(rooms.values(), key=len), HISTORY_S * RATE_HZ)
        state = candidate.listen(room, CLICKS_ON)
    else:
        print("no recording of the room, so nothing is cleaned after one")

    for name, wav in read_takes(TEST_ONLY_LABEL).items():
        write_pair(candidate, wav, CLICKS_ON, folder, f"{name}_from_a_fresh_start")
        if state:
            write_pair(candidate, wav, CLICKS_ON, folder, f"{name}_after_his_room", state)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that holds best.pt")
    args = parser.parse_args()

    candidate, folder = load(args.run), RUNS / args.run / "listen"
    shutil.rmtree(folder, ignore_errors=True)
    for heldout in (HELDOUT, HELDOUT_OWNER):
        if heldout.exists():
            write_heldout_pairs(candidate, heldout, folder / heldout.name)
    write_owner_pairs(candidate, folder)


if __name__ == "__main__":
    main()
