"""Keeps training and scoring out of the way of whoever works on this PC."""

import ctypes
import os
import subprocess
import time

import torch

FOREIGN_LIMIT_MIB = 6144
FREE_LIMIT_MIB = 3072


def give_way_to_the_desktop() -> None:
    """Drops our CPU and GPU priority, the loader workers inherit it."""
    below_normal, gpu_below_normal = 0x4000, 1
    ours = ctypes.c_void_p(-1)
    cpu_ok = ctypes.windll.kernel32.SetPriorityClass(ours, below_normal)
    gpu_status = ctypes.windll.gdi32.D3DKMTSetProcessSchedulingPriorityClass(ours, gpu_below_normal)
    print(f"below normal priority: cpu {bool(cpu_ok)}, gpu {gpu_status == 0}", flush=True)


def ask_gpu(query: str) -> str:
    return subprocess.run(["nvidia-smi", query, "--format=csv,noheader,nounits"],
                          capture_output=True, text=True, check=True).stdout


def wait_for_a_free_gpu() -> None:
    while True:
        lines = ask_gpu("--query-compute-apps=pid,process_name").lower().splitlines()
        others = [line for line in lines if "python" in line and not line.startswith(f"{os.getpid()},")]
        if not others:
            return
        print("waiting for", others, flush=True)
        time.sleep(30)


def claim_the_gpu() -> None:
    wait_for_a_free_gpu()
    if the_owner_needs_the_gpu():
        raise SystemExit("not started, the owner needs the GPU")


def the_owner_needs_the_gpu() -> bool:
    used, total = map(int, ask_gpu("--query-gpu=memory.used,memory.total").split(","))
    ours = torch.cuda.memory_reserved() // 2**20 + 300
    print(f"gpu: {used} MiB used, about {ours} ours", flush=True)
    return used - ours > FOREIGN_LIMIT_MIB or total - used < FREE_LIMIT_MIB
