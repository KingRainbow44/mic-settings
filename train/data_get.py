"""Downloads VCTK 0.92, FSD50K and the ESC-50 mouse clicks. Safe to rerun, it resumes."""

import hashlib
import shutil
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from paths import ARCHIVES, DATA, ESC50, FSD50K, VCTK

ZENODO = "https://zenodo.org/api/records/4060432/files/{}/content"
SPLIT_PART = 3221225472

# Sizes and md5 sums come from the Zenodo record.
FSD_FILES = {
    "FSD50K.ground_truth.zip": (334701, "ca27382c195e37d2269c4c866dd73485"),
    "FSD50K.metadata.zip": (6700838, "b9ea0c829a411c1d42adb9da539ed237"),
    "FSD50K.doc.zip": (6984, "3516162b82dc2945d3e7feba0904e800"),
    "FSD50K.eval_audio.zip": (3037675767, "6fa47636c3a3ad5c7dfeba99f2637982"),
    "FSD50K.eval_audio.z01": (SPLIT_PART, "3090670eaeecc013ca1ff84fe4442aeb"),
    "FSD50K.dev_audio.zip": (2306663327, "c480d119b8f7a7e32fdb58f3ea4d6c5a"),
    "FSD50K.dev_audio.z01": (SPLIT_PART, "faa7cf4cc076fc34a44a479a5ed862a3"),
    "FSD50K.dev_audio.z02": (SPLIT_PART, "8f9b66153e68571164fb1315d00bc7bc"),
    "FSD50K.dev_audio.z03": (SPLIT_PART, "1196ef47d267a993d30fa98af54b7159"),
    "FSD50K.dev_audio.z04": (SPLIT_PART, "d088ac4e11ba53daf9f7574c11cccac9"),
    "FSD50K.dev_audio.z05": (SPLIT_PART, "81356521aa159accd3c35de22da28c7f"),
}
# The old direct link now answers with a web page, this bundle holds the same zip.
VCTK_URLS = [
    "https://datashare.ed.ac.uk/download/DS_10283_3443.zip",
    "https://datashare.is.ed.ac.uk/download/DS_10283_3443.zip",
]
VCTK_BUNDLE_BYTES = 11749118645
# The server publishes no checksum, this one is from torchaudio.
VCTK_SHA256 = "f96258be9fdc2cbff6559541aae7ea4f59df3fcaf5cf963aae5ca647357e359c"

ESC50_URL = (
    "https://codeload.github.com/karolpiczak/ESC-50/zip/33c8ce9eb2cf0b1c2f8bcf322eb349b6be34dbb6"
)

SEGMENT_BYTES = 256 << 20
CONNECTIONS_PER_SERVER = 8

SEVEN_ZIP = shutil.which("7z") or r"C:\Program Files\7-Zip\7z.exe"


def fetch_segment(urls: list[str], target: Path, first: int, size_bytes: int) -> None:
    for attempt in range(40):
        have = target.stat().st_size if target.exists() else 0
        if have == size_bytes:
            return
        if have > size_bytes:
            target.unlink()
            have = 0

        # Both servers throttle each connection, and curl can't resume inside a range itself.
        with open(target, "ab") as file:
            subprocess.run(
                ["curl", "-sSfL", "--speed-limit", "2000", "--speed-time", "60",
                 "-r", f"{first + have}-{first + size_bytes - 1}", urls[attempt % len(urls)]],
                stdout=file, check=False,
            )
        time.sleep(min(attempt, 20))
    raise SystemExit(f"gave up on {target.name}")


def fetch(urls: list[str], target: Path, size_bytes: int, pool: ThreadPoolExecutor) -> None:
    if target.exists() and target.stat().st_size == size_bytes:
        return
    segments = []
    for index, first in enumerate(range(0, size_bytes, SEGMENT_BYTES)):
        part = target.with_name(f"{target.name}.part{index:03}")
        length = min(SEGMENT_BYTES, size_bytes - first)
        segments.append((part, pool.submit(fetch_segment, urls, part, first, length)))
    for _, job in segments:
        job.result()

    joining = target.with_name(target.name + ".joining")
    with open(joining, "wb") as out:
        for part, _ in segments:
            with open(part, "rb") as file:
                shutil.copyfileobj(file, out, 1 << 22)
    joining.replace(target)
    for part, _ in segments:
        part.unlink()


def verify(path: Path, algorithm: str, expected: str) -> None:
    stamp = path.with_name(path.name + ".ok")
    if stamp.exists():
        return
    with open(path, "rb") as file:
        actual = hashlib.file_digest(file, algorithm).hexdigest()
    if actual != expected:
        path.unlink()
        raise SystemExit(f"{path.name}: {algorithm} {actual}, expected {expected}. Deleted, run again.")
    stamp.touch()


def unpack(archive: Path, target: Path, *patterns: str) -> None:
    stamp = target / f".{archive.name}.unpacked"
    if stamp.exists():
        return
    target.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [SEVEN_ZIP, "x", "-y", "-bso0", "-bsp0", f"-o{target}", str(archive), *patterns], check=True
    )
    stamp.touch()


def get_fsd_file(name: str, pool: ThreadPoolExecutor) -> None:
    size_bytes, md5 = FSD_FILES[name]
    path = ARCHIVES / name
    fetch([ZENODO.format(name)], path, size_bytes, pool)
    verify(path, "md5", md5)
    print("have", name, flush=True)


def get_vctk(pool: ThreadPoolExecutor) -> None:
    if (VCTK / ".VCTK-Corpus-0.92.zip.unpacked").exists():
        return
    bundle = ARCHIVES / "DS_10283_3443.zip"
    fetch(VCTK_URLS, bundle, VCTK_BUNDLE_BYTES, pool)
    unpack(bundle, ARCHIVES / "vctk_bundle")
    corpus = ARCHIVES / "vctk_bundle" / "VCTK-Corpus-0.92.zip"
    verify(corpus, "sha256", VCTK_SHA256)
    unpack(corpus, VCTK, "-r", "*_mic1.flac", "*.txt")
    print("have VCTK", flush=True)


def get_esc50_mouse_clicks() -> None:
    archive = ARCHIVES / "ESC-50.zip"
    if not archive.exists():
        # GitHub gives this zip no length, so it can't resume.
        partial = archive.with_name(archive.name + ".joining")
        subprocess.run(
            ["curl", "-sSfL", "--retry", "20", "--retry-all-errors", "-o", str(partial), ESC50_URL],
            check=True,
        )
        partial.replace(archive)
    unpack(archive, ESC50, "-r", "*-31.wav", "esc50.csv", "LICENSE")
    print("have ESC-50 mouse clicks", flush=True)


def main() -> None:
    free_gb = shutil.disk_usage(DATA.parent).free / 1e9
    if free_gb < 130 and not (VCTK / ".VCTK-Corpus-0.92.zip.unpacked").exists():
        raise SystemExit(f"only {free_gb:.0f} GB free, 130 GB wanted")
    ARCHIVES.mkdir(parents=True, exist_ok=True)

    with (
        ThreadPoolExecutor(2 + len(FSD_FILES)) as files,
        ThreadPoolExecutor(CONNECTIONS_PER_SERVER) as edinburgh,
        ThreadPoolExecutor(CONNECTIONS_PER_SERVER) as zenodo,
    ):
        jobs = [files.submit(get_vctk, edinburgh), files.submit(get_esc50_mouse_clicks)]
        jobs += [files.submit(get_fsd_file, name, zenodo) for name in FSD_FILES]
        for job in jobs:
            job.result()

    for name in FSD_FILES:
        if name.endswith(".zip"):
            unpack(ARCHIVES / name, FSD50K)
    print("done", flush=True)


if __name__ == "__main__":
    sys.exit(main())
