"""Puts the export of a run where the app keeps that network and its golden files."""

import argparse
import shutil
from pathlib import Path

import numpy as np

from export import GOLDEN_SWITCHES, read_weights
from net import FRAME_SAMPLES, Stepper
from paths import RUNS

CRATE = Path(__file__).resolve().parents[1] / "crates" / "model"
GPU_CRATE = CRATE.with_name("gpu")
WHOLE = {
    "weights.bin": "weights.bin",
    "golden_input.f32": "tests/golden/input.f32",
    **{f"golden_{name}.f32": f"tests/golden/output_{name}.f32" for name in GOLDEN_SWITCHES},
}
GPU_WHOLE = {
    "step.onnx": "net/gpu_net.onnx",
    **{f"golden_{name}.f32": f"tests/golden/output_{name}.f32" for name in GOLDEN_SWITCHES},
}
FIRST_FRAMES = {
    "golden_features_all.f32": "tests/golden/features_all.f32",
    "golden_network_all.f32": "tests/golden/network_all.f32",
}
# A made-up network of other sizes that stays in the crate. It hears the same input.
SMALL_WEIGHTS = "tests/golden/small_weights.bin"
SMALL_OUTPUT = "tests/golden/small_output.f32"
SMALL_SWITCHES = (True, False, True)
# The crate's own tests count on this many.
FRAMES = 100


def refuse_a_half(export: Path, *names: str) -> None:
    missing = [name for name in names if not (export / name).exists()]
    if missing:
        raise SystemExit(f"{export} is not finished, it has no {', '.join(missing)}")


def put_in_app(export: Path, crate: Path) -> None:
    refuse_a_half(export, *WHOLE, *FIRST_FRAMES)
    sizes, small = read_weights(export / "weights.bin").sizes, read_weights(crate / SMALL_WEIGHTS)
    for name, target in WHOLE.items():
        shutil.copyfile(export / name, crate / target)
    per_frame = (sizes.features, sizes.bands + sizes.filter_values)
    for (name, target), values in zip(FIRST_FRAMES.items(), per_frame, strict=True):
        np.fromfile(export / name, "<f4", FRAMES * values).tofile(crate / target)
    wav = np.fromfile(export / "golden_input.f32", "<f4", FRAMES * FRAME_SAMPLES)
    push = Stepper(small, SMALL_SWITCHES).push
    np.concatenate([push(frame) for frame in wav.reshape(-1, FRAME_SAMPLES)]).tofile(crate / SMALL_OUTPUT)
    print(*(crate / target for target in (*WHOLE.values(), *FIRST_FRAMES.values(), SMALL_OUTPUT)), sep="\n")


def put_in_gpu_crate(export: Path, crate: Path, heard: Path) -> None:
    """The app's tests feed both networks the one input that the model crate keeps, that is 'heard'."""
    refuse_a_half(export, "golden_input.f32", *GPU_WHOLE)
    if (export / "golden_input.f32").read_bytes() != heard.read_bytes():
        raise SystemExit(f"the golden outputs in {export} belong to another input than {heard}")

    for name, target in GPU_WHOLE.items():
        (crate / target).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(export / name, crate / target)
        print(crate / target)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that holds an export")
    export = RUNS / parser.parse_args().run / "export"
    if (export / "step.onnx").exists() and not (export / "weights.bin").exists():
        put_in_gpu_crate(export, GPU_CRATE, CRATE / WHOLE["golden_input.f32"])
    else:
        put_in_app(export, CRATE)


if __name__ == "__main__":
    main()
