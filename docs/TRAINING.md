# Train your own noise filters

This trains the noise filters on your keyboard, mouse, room and voice, and builds a copy of mic-settings that uses them. Your recordings stay on your PC.

There are two networks: the small one for the processor, which everyone uses, and an optional larger one for the graphics card. You can train only the first.

## What you need

- Windows. The training scripts call Windows functions, so they don't run on Linux as they are.
- An NVIDIA graphics card. The defaults were trained on an RTX 3060 with 12 GB; smaller cards haven't been tried.
- 130 GB of free disk space for the public recordings.
- [uv](https://docs.astral.sh/uv/), [7-Zip](https://www.7-zip.org) and everything under [Build](../README.md#build).
- About an hour of recording, and a night in which the PC can work alone.

## Record your sounds

1. Clone this repository and open a terminal in its folder.

   ```powershell
   git clone https://github.com/KingRainbow44/mic-settings
   cd mic-settings
   ```

2. If mic-settings is installed on your microphone, press "Uninstall" under Setup. Otherwise you would record sound that is already cleaned.

3. Open the recorder from the repository folder. It saves to `recordings/` in the folder you start it from, and that is where the training looks.

   ```powershell
   PATH_TO_UNPACKED_RELEASE\mic-settings.exe record --window
   ```

4. Record takes for each label. The minutes are a guide.

   | Label | What to record | Minutes | What it teaches |
   |---|---|---|---|
   | `typing` | only typing: slow, fast, gaming | 15 | remove it |
   | `mouse` | only clicks and scrolling | 10 | remove it |
   | `room` | nothing but the room, with fans on | 5 | remove it |
   | `speech` | talking, without touching the keyboard | 15 | keep it |
   | `keep` | dropping things, cups, eating, drinking | 10 | keep it |
   | `speech_typing_test` | talking while typing | 3 | nothing, it's for you to listen to |

Make at least two takes of every label, better three to five of similar length. One take in five, and at least one, is held back to measure the result, so a single take leaves nothing to measure with. A take needs 5 seconds or more, and about a tenth of it should hold nothing but the room.

A label you skip is trained from public recordings alone.

Don't rename takes or edit `recordings/split.json` afterwards. That file remembers which takes were held back; if one slips into the training, the score no longer means anything.

## Prepare the data

1. Set up Python. All commands from here on run in the `train` folder.

   ```powershell
   cd train
   uv venv --python cpython-3.11-windows-x86_64 .venv
   uv pip install --python .venv\Scripts\python.exe -r requirements.txt
   $py = ".venv\Scripts\python.exe"
   ```

2. Download the public recordings (VCTK, FSD50K and the mouse clicks of ESC-50). If it stops, run it again and it goes on.

   ```powershell
   & $py data_get.py
   ```

3. Sort and clean all recordings, then build the test sets. `mix.py` prints `missing` for each test that has no recordings.

   ```powershell
   & $py data_prep.py
   & $py mix.py
   ```

After new recordings, start again at step 3.

## Train the processor network

1. Close games and other programs that use the graphics card, then start the training. `my_filter` is a name you choose.

   ```powershell
   & $py train.py my_filter --hours 4.3
   ```

   It saves every 1,000 steps. It stops by itself when less than 3 GB of the graphics card is free or other programs use more than 6 GB; run the same line with `--resume` to go on. On the RTX 3060, 4.3 hours gave 52,001 steps.

2. Score it on the held-back takes. This takes about 13 minutes.

   ```powershell
   & $py score.py my_filter
   ```

   `heldout_owner` in the output is your own set, and `heldout_public` the public one. Look at `each click` first: the goal is 20 dB or more, both in the median and in the worst tenth. Under `voice`, no clip should lose more than 3 dB.

3. Listen to it. The numbers can't tell you how your voice sounds.

   ```powershell
   & $py listen.py my_filter
   ```

   `runs\my_filter\listen\` then has pairs of files: `_in.wav` is the recording, `_out.wav` the cleaned one.

## Train the graphics card network

This is optional, and the processor network doesn't depend on it. The first command starts from the published weights of [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) and teaches it the three switches; the second does the real training.

```powershell
& $py gpu_start.py my_gpu_start --hours 1.9
& $py gpu_train.py my_gpu_filter my_gpu_start --hours 4.7
& $py score.py my_gpu_filter
& $py listen.py my_gpu_filter
```

## Put the filters into the program

1. Export the network and copy it into the source. Do the same for `my_gpu_filter` if you trained it.

   ```powershell
   & $py export.py my_filter
   & $py put_in_app.py my_filter
   ```

2. Go back to the repository folder, check that the program computes the same as the training did, and build the package.

   ```powershell
   cd ..
   cargo test -p mic-settings-model -p mic-settings-gpu
   pwsh tools/package.ps1
   ```

3. Turn off "Use the GPU", close the window, and unpack the zip from `dist\` over your old copy.

4. Start `mic-settings.exe`, pick your microphone and press "Install" under Setup. If it's still installed from before, press "Repair".

5. Type without talking and listen in the Test section of the window. "Bypass" gives you the plain microphone to compare.

## Before you share your filters

The public recordings include clips that are for non-commercial use only, so treat your networks the same way and keep the credits in [`WEIGHTS-LICENSE.txt`](../crates/model/WEIGHTS-LICENSE.txt). Networks trained on your recordings have also learned from your voice. `recordings/`, `train/data/` and `train/runs/` are ignored by git, so your takes don't end up in a commit by accident.
