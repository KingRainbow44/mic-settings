import os
from pathlib import Path

# A worktree has no data of its own, so there this points at the main checkout.
TRAIN_ROOT = Path(os.environ.get("MIC_TRAIN_ROOT", Path(__file__).parent)).resolve()
DATA = TRAIN_ROOT / "data"
RUNS = TRAIN_ROOT / "runs"
SCORES = RUNS / "scores"

ARCHIVES = DATA / "archives"
FSD50K = DATA / "fsd50k"
ESC50 = DATA / "esc50"
VCTK = DATA / "vctk"
CLIPS = DATA / "clips"
CLIP_LIST = DATA / "splits" / "clips.csv"
HELDOUT = DATA / "heldout_public"
HELDOUT_OWNER = DATA / "heldout_owner"

# Where 'mic-settings record' saves when it runs in the project folder.
RECORDINGS = TRAIN_ROOT.parent / "recordings"
# Next to the recordings, so it survives when the data folder is deleted.
SPLIT_LIST = RECORDINGS / "split.json"
