"""Points the scripts at a made-up data folder and hides the GPU, before they are imported."""

import atexit
import os
import shutil
import sys
import tempfile
from pathlib import Path

if "paths" in sys.modules:
    raise SystemExit("the real data folder is set already. Run python -m unittest from train/")

FOLDER = Path(tempfile.mkdtemp(prefix="mic-settings-train-"))
atexit.register(shutil.rmtree, FOLDER, ignore_errors=True)
os.environ["MIC_TRAIN_ROOT"] = str(FOLDER / "train")
os.environ["CUDA_VISIBLE_DEVICES"] = "-1"
