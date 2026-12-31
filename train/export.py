"""Writes the network of a run as one file for the app, and golden vectors for its tests."""

import argparse
import struct
from pathlib import Path

import numpy as np
import torch

from data_prep import RATE_HZ
from gpu_net import STATE, GpuNet, Step
from load_run import load
from mix import STEMS, Mixer
from net import BINS, FRAME_SAMPLES, WINDOW_SAMPLES, Net, Sizes, Remover, Stepper, band_centres
from paths import RUNS

MAGIC = b"MICNET01"
HEADER = ("frame_samples", "window_samples", "bins", "bands", "low_bins", "taps", "blocks", "switches",
          "features", "hidden", "layers", "weights")
GOLDEN_SWITCHES = {"clicks": (True, True, False), "hiss": (False, False, True), "all": (True, True, True)}
GOLDEN_S = 4


def header_of(net: Net) -> dict:
    return vars(net.sizes) | {
        "frame_samples": FRAME_SAMPLES, "window_samples": WINDOW_SAMPLES, "bins": BINS, "switches": 3,
        "features": net.sizes.features, "weights": sum(tensor.numel() for tensor in net.state_dict().values()),
    }


def write_weights(net: Net, folder: Path) -> None:
    header, centres, tensors = header_of(net), band_centres(net.sizes.bands), net.state_dict()
    with open(folder / "weights.bin", "wb") as file:
        file.write(MAGIC + struct.pack(f"<{len(HEADER)}I", *(header[name] for name in HEADER)))
        file.write(centres.astype("<u4").tobytes())
        for tensor in tensors.values():
            file.write(tensor.numpy().astype("<f4").tobytes())

    write_lines(folder / "weights.txt", [
        f"weights.bin, little-endian: {len(MAGIC)} bytes {MAGIC.decode()}, then these u32 values",
        *(f"{name} {header[name]}" for name in HEADER),
        "then one u32 per band, the bin of its centre: " + " ".join(map(str, centres)),
        "then these float32 tensors, row-major, in this order",
        *(f"{name} {' '.join(map(str, tensor.shape))}" for name, tensor in tensors.items()),
    ])


def write_lines(path: Path, lines: list[str]) -> None:
    path.write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")


def read_weights(path: Path) -> Net:
    """Builds the network from the file alone, as the Rust side has to."""
    data = path.read_bytes()
    start = len(MAGIC) + 4 * len(HEADER)
    if len(data) < start or not data.startswith(MAGIC):
        raise SystemExit(f"{path} is not a weight file")
    header = dict(zip(HEADER, struct.unpack_from(f"<{len(HEADER)}I", data, len(MAGIC)), strict=True))
    start += 4 * header["bands"]
    if len(data) != start + 4 * header["weights"]:
        raise SystemExit(f"{path} has {len(data)} bytes, its sizes ask for {start + 4 * header['weights']}")

    net = Net(Sizes(**{name: header[name] for name in vars(Sizes())})).eval()
    state, flat = net.state_dict(), torch.from_numpy(np.frombuffer(data, "<f4", offset=start).copy())
    pieces = flat.split([tensor.numel() for tensor in state.values()])
    net.load_state_dict({name: piece.view_as(state[name]) for name, piece in zip(state, pieces, strict=True)})
    return net


def golden_input() -> tuple[np.ndarray, list[str]]:
    """Mixes public validation clips only, because the result goes into git."""
    rng = np.random.default_rng([0, 0])
    # Skips eight draws, so this stays the very mix the first golden files were made of.
    rng.random(8)
    stems, used = Mixer("val", ("public",)).example(rng, STEMS[:4], GOLDEN_S * RATE_HZ)
    return stems.sum(0), [clip for clips in used.values() for clip in clips]


def write_golden(net: Net, wav: np.ndarray, folder: Path) -> None:
    sizes = net.sizes
    lines = [f"golden_input.f32 {len(wav)} samples, pushed in frames of {FRAME_SAMPLES} from fresh state"]
    wav.astype("<f4").tofile(folder / "golden_input.f32")
    for name, switches in GOLDEN_SWITCHES.items():
        stepper, heard, decided, out = Stepper(net, switches), [], [], []
        for frame in wav.reshape(-1, FRAME_SAMPLES):
            spectrum, features = stepper.hear(frame)
            gains, taps = stepper.network(features)
            heard.append(features)
            decided.append(np.concatenate([gains, taps]))
            out.append(stepper.sound(spectrum, gains, taps))

        for kind, rows in (("", out), ("features_", heard), ("network_", decided)):
            np.stack(rows).astype("<f4").tofile(folder / f"golden_{kind}{name}.f32")
        lines += [
            f"golden_{name}.f32 keyboard {switches[0]:d} mouse {switches[1]:d} hiss {switches[2]:d}",
            f"golden_features_{name}.f32 {sizes.features} per frame, what goes into the network",
            f"golden_network_{name}.f32 {sizes.bands} gains, then {sizes.filter_values} filter values "
            "per frame, by tap, bin, then real and imaginary",
        ]
    write_lines(folder / "golden.txt", lines)


def write_export(net: Net, wav: np.ndarray, folder: Path) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    write_weights(net, folder)
    again = read_weights(folder / "weights.bin").state_dict()
    if not all(torch.equal(tensor, again[name]) for name, tensor in net.state_dict().items()):
        raise SystemExit("the weight file does not give the same weights back")
    write_golden(net, wav, folder)


def write_step(net: GpuNet, path: Path) -> None:
    empty = [torch.zeros(shape) for shape in STATE.values()]
    torch.onnx.export(
        Step(net), (torch.zeros(1, FRAME_SAMPLES), torch.ones(1, 3), *empty), str(path), dynamo=False,
        opset_version=17, input_names=["samples", "switches", *STATE],
        output_names=["cleaned", *(f"{name}_next" for name in STATE)],
    )


def write_gpu_export(net: GpuNet, wav: np.ndarray, folder: Path) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    write_step(net, folder / "step.onnx")
    wav.astype("<f4").tofile(folder / "golden_input.f32")
    lines = [f"golden_input.f32 {len(wav)} samples, pushed in frames of {FRAME_SAMPLES} from a state of zeros"]
    for name, switches in GOLDEN_SWITCHES.items():
        # Not made by the step itself, so a mistake in the step shows.
        Remover(net, "golden").process(wav, switches).astype("<f4").tofile(folder / f"golden_{name}.f32")
        lines.append(f"golden_{name}.f32 keyboard {switches[0]:d} mouse {switches[1]:d} hiss {switches[2]:d}")

    lines += ["step.onnx, float32, besides samples [1, 480] and switches [1, 3] in and cleaned [1, 480] out:"]
    lines += [f"{name} {' '.join(map(str, shape))}, comes back as {name}_next" for name, shape in STATE.items()]
    write_lines(folder / "golden.txt", lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that holds best.pt")
    parser.add_argument("--out", type=Path, help="another folder than runs/<run>/export")
    args = parser.parse_args()

    folder = args.out or RUNS / args.run / "export"
    net = load(args.run).net
    write = write_gpu_export if isinstance(net, GpuNet) else write_export
    write(net, golden_input()[0], folder)
    for path in sorted(folder.iterdir()):
        print(path, path.stat().st_size)


if __name__ == "__main__":
    main()
