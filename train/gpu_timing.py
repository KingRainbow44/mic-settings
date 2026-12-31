"""Times the ONNX step of a run one frame at a time, on the CPU, with CUDA or with DirectML."""

import argparse
import json
import sys
import time
from pathlib import Path

import numpy as np

from desktop import ask_gpu
from export import GOLDEN_SWITCHES
from mix import ALL_ON
from net import FRAME_SAMPLES
from paths import RUNS

# Each build of ONNX Runtime is a package of the same name, so the two for the GPU sit apart.
PROVIDERS = {
    "cpu": (None, "CPUExecutionProvider", {}, "cpu"),
    "cuda": (RUNS / "gpu_net" / "pydeps_cuda", "CUDAExecutionProvider",
             {"arena_extend_strategy": "kSameAsRequested"}, "cuda"),
    "directml": (RUNS / "gpu_net" / "pydeps_directml", "DmlExecutionProvider", {}, "dml"),
}
SKIPPED_FRAMES = 100
LATE_MS = 5


def gpu_used_mib() -> int:
    return int(ask_gpu("--query-gpu=memory.used"))


def gpu_state() -> dict:
    asked = "pstate,clocks.sm,clocks.mem,utilization.gpu,power.draw"
    return dict(zip(asked.split(","), ask_gpu(f"--query-gpu={asked}").strip().split(", "), strict=True))


class Runner:
    """Keeps the state where the network runs, so only the sound crosses to the GPU and back."""

    def __init__(self, onnxruntime, session, device: str):
        self.session, self.device = session, device
        self.of = onnxruntime.OrtValue.ortvalue_from_numpy
        self.shapes = {value.name: value.shape for value in session.get_inputs()[2:]}

    def fresh(self, switches) -> None:
        self.switches = self.of(np.array([switches], np.float32), self.device, 0)
        self.state = [self.of(np.zeros(shape, np.float32), self.device, 0) for shape in self.shapes.values()]

    def push(self, frame: np.ndarray) -> np.ndarray:
        binding = self.session.io_binding()
        binding.bind_cpu_input("samples", frame[None])
        binding.bind_ortvalue_input("switches", self.switches)
        for name, value in zip(self.shapes, self.state, strict=True):
            binding.bind_ortvalue_input(name, value)
        binding.bind_output("cleaned")
        for name in self.shapes:
            binding.bind_output(f"{name}_next", self.device)
        self.session.run_with_iobinding(binding)

        cleaned, *self.state = binding.get_outputs()
        return cleaned.numpy()[0]

    def clean(self, wav: np.ndarray, switches) -> np.ndarray:
        self.fresh(switches)
        return np.concatenate([self.push(frame) for frame in wav.reshape(-1, FRAME_SAMPLES)])


def start_session(onnxruntime, step: Path, name: str, options_of_provider: dict):
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = options.inter_op_num_threads = 1
    # DirectML doesn't work with it.
    options.enable_mem_pattern = name != "DmlExecutionProvider"
    session = onnxruntime.InferenceSession(str(step), options, providers=[(name, options_of_provider)])
    if session.get_providers()[0] != name:
        raise SystemExit(f"{name} did not start, only {session.get_providers()}")
    return session


def time_frames(push, frames, count: int, period_s: float, fill_s: float = 0) -> dict:
    """Waits out the rest of each period like live sound does, an idle GPU clocks down meanwhile."""
    cost_ms, due = [], time.perf_counter()
    for index in range(count):
        while (left_s := due - time.perf_counter()) > 0:
            if fill_s and left_s > 0.004:
                push(frames[0])
                time.sleep(min(fill_s, left_s - 0.004))
            else:
                time.sleep(max(left_s - 0.002, 0))
        start = time.perf_counter()
        push(frames[index % len(frames)])
        cost_ms.append((time.perf_counter() - start) * 1000)
        due = max(due + period_s, start)

    kept_ms = np.array(cost_ms[SKIPPED_FRAMES:])
    middle, high = np.percentile(kept_ms, [50, 99])
    return {"median_ms": round(middle, 3), "p99_ms": round(high, 3), "worst_ms": round(kept_ms.max(), 3),
            f"over_{LATE_MS}_ms": int(np.sum(kept_ms > LATE_MS)), "gpu": gpu_state()}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", help="folder in runs/ that holds an export")
    parser.add_argument("provider", choices=PROVIDERS)
    parser.add_argument("--frames", type=int, default=3000, help=f"the first {SKIPPED_FRAMES} are left out")
    args = parser.parse_args()
    export = RUNS / args.run / "export"
    packages, name, options, device = PROVIDERS[args.provider]
    report = {"provider": args.provider, "gpu_before_mib": gpu_used_mib(), "gpu": gpu_state()}

    start = time.perf_counter()
    if packages:
        sys.path.insert(0, str(packages))
    import onnxruntime

    if args.provider == "cuda":
        # The CUDA and cuDNN files are the ones that came with PyTorch.
        onnxruntime.preload_dlls(directory=str(Path(sys.prefix) / "Lib/site-packages/torch/lib"))
    report |= {"onnxruntime": onnxruntime.__version__, "import_s": round(time.perf_counter() - start, 3)}

    start = time.perf_counter()
    runner = Runner(onnxruntime, start_session(onnxruntime, export / "step.onnx", name, options), device)
    report["session_s"] = round(time.perf_counter() - start, 3)
    wav = np.fromfile(export / "golden_input.f32", "<f4")
    frames = wav.reshape(-1, FRAME_SAMPLES)
    start = time.perf_counter()
    runner.fresh(ALL_ON)
    runner.push(frames[0])
    report["first_frame_s"] = round(time.perf_counter() - start, 3)

    for setting, switches in GOLDEN_SWITCHES.items():
        golden = np.fromfile(export / f"golden_{setting}.f32", "<f4")
        report[f"golden_{setting}_max_difference"] = float(np.abs(runner.clean(wav, switches) - golden).max())
    report["back_to_back"] = time_frames(runner.push, frames, args.frames, 0)
    report["every_10_ms"] = time_frames(runner.push, frames, args.frames, 0.01)
    if packages:
        # Wasted frames between the real ones show what a card that stays awake would do.
        report["every_10_ms_kept_awake"] = time_frames(runner.push, frames, args.frames, 0.01, fill_s=0.001)
    report["gpu_after_mib"] = gpu_used_mib()
    print(json.dumps(report, indent=1))


if __name__ == "__main__":
    main()
