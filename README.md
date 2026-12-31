# mic-settings

> [!NOTE]
> This project was created and maintained by Claude Opus 5.6

mic-settings takes keyboard clicks, mouse clicks, hiss and fan noise out of your microphone, for every app at once. It keeps your voice, and it's trained to keep other sounds such as a dropped object, eating and drinking.

- **Windows:** the cleaning runs inside the Windows audio engine, on the microphone you already have. Apps keep the same microphone selected, and no new device shows up.
- **Linux:** a small PipeWire daemon offers a second microphone named `Mic (clean)`, which you pick in your apps.

A window sets what is removed and how strongly, plus EQ, a compressor and the output level. You can close it; the cleaning goes on without it. The added delay is 20 ms.

## Install

Download the package for your system from the [latest release](https://github.com/KingRainbow44/mic-settings/releases/latest) and unpack it. The `README.txt` inside has every step, including how to remove it.

On Windows, start `mic-settings.exe`, pick your microphone and press "Install" under Setup. On Linux, copy the program and its systemd unit as `README.txt` says, then start the daemon.

Before you install on Windows:

- The microphone has to run at 48,000 Hz.
- All sound on the PC stops for a moment during the install.
- The program isn't signed. If Windows refuses to load it into the audio engine, the install sets `DisableProtectedAudioDG`, which lowers the protection of the Windows audio process for the whole PC. It tells you when it does, and the uninstall puts the old value back. The effect on anti-cheat software and protected playback hasn't been tested.
- Apps that open the microphone in raw or exclusive mode skip the cleaning.

## The default noise filters

Two trained networks come with the program. The small one runs on the processor and is the default. The larger one runs on the graphics card, on Windows only, when you turn on "Use the GPU".

Both were trained on public recordings only. On 400 held-out public clips, the processor network turned typing on its own down by 42.8 dB in the median and mouse clicks by 40.0 dB.

Your keyboard may not sound like the ones in those recordings. On one desk with a keyboard and a microphone the networks had never heard, the processor network let 48 % of the key presses through, and more after it had listened to the room for a while. Training on recordings from that desk fixed it for keys pressed in silence. Keys pressed under a spoken word are only partly removed by every network trained so far.

If the defaults leave your keyboard in, [train your own noise filters](docs/TRAINING.md).

## Build

You need [Rust](https://rustup.rs); `rust-toolchain.toml` picks the version. Windows also needs the Visual Studio C++ build tools and PowerShell 7.4 or newer. The Linux libraries are listed in [`gate.yml`](.github/workflows/gate.yml).

```sh
pwsh tools/package.ps1   # Windows
bash tools/package.sh    # Linux
```

The package lands in `dist/`. To run formatting, lints, tests and the licence check, install `cargo-deny` and run `cargo run -p mic-settings-gate`.

| Folder | Holds |
|---|---|
| `crates/dsp` | filters, EQ, compressor, limiter and the sound chain |
| `crates/model` | the processor network and the code that runs it |
| `crates/gpu` | the graphics card network and the exchange with its helper process |
| `crates/state` | the settings shared between the window and the sound, and the profiles |
| `crates/devices` | microphones, recording and playback |
| `crates/apo` | the part that Windows loads into its audio engine, and its setup |
| `crates/pw` | the PipeWire host |
| `src/mic-settings` | the program and its window |
| `train` | the training scripts, in Python |

## Known limits

- The Linux version builds and passes its tests, but nobody has used it on a real Linux desktop yet.
- A Windows or driver update, or another USB port, can remove the cleaning. "Repair" under Setup brings it back.

## Licence

The code is under the [MIT License](LICENSE). The trained networks are under [CC BY-NC 4.0](crates/model/WEIGHTS-LICENSE.txt), so they are **not for commercial use**: some of the recordings they were trained on don't allow it. [NOTICE](NOTICE) credits the third-party parts.
