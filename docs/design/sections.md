# The sections

Section labels: “Remove”, “Tone”, “Test”, “GPU”, “Setup” on Windows and “Daemon” on Linux, “Levels”.

Every control writes its value to the shared block at once, also while a slider is dragged. The window never
writes a value outside the range in 2.4 of the architecture: one bad value would stop the cleaning.

## Remove

| Control | Kind | Parameter | Default | Help |
|---|---|---|---|---|
| “Keyboard” | switch row | `remove_keyboard` | on | “Key presses” |
| “Mouse” | switch row | `remove_mouse` | on | “Clicks and the scroll wheel” |
| “Hiss and fans” | switch row | `remove_hiss` | off | “Steady noise in the background” |
| “Strength” | slider row, 0 to 100, step 1 | `strength`, 0.0 to 1.0 | “100%” | |

Under the slider, as body text and not as a help line, because it is what the three switches promise: “Your
voice, dropped things, eating and drinking stay.”

With all three switches off that line reads “All three are off, so the strength changes nothing.” The slider
stays usable.

## Tone

### Profile

Label “Profile”, a `Select`, then the button “Save as…”. Help: “A profile holds everything under Remove and
Tone.”

- The list has “K669 (built in)” first, then the user's profiles by name.
- After any change under Remove or Tone the picker shows “{name}, changed”, and so does its line in the open
  list. The change is in use already. Choosing that line goes back to the saved values, after the question below.
- The window does not store which profile is the current one. After a restart it shows the profile that holds
  the same values as the sound, the built-in one first, else “K669, changed”.
- Picking a profile loads it at once. If the current one is changed, a dialog asks first:
  - Title: “Load “{name}”?”
  - Body: “Your changes to “{current}” are not saved as a profile and will be lost.”
  - Buttons: “Cancel”, “Load”

**Save as…** opens a dialog.

- Title “Save profile”, field “Name”, buttons “Cancel” and “Save”. The field starts with the current name, or
  empty for K669. Enter saves.
- Help: “Holds everything under Remove and Tone. Bypass and the GPU switch are not part of it.”
- Name taken: the help reads ““{name}” exists. Saving replaces it.” and the button “Replace”.
- Name is K669: “K669 is built in and cannot be replaced. Pick another name.” Save is disabled.
- A character that a file name cannot hold: “A name cannot contain \ / : * ? " < > |” Save is disabled.
- Empty: Save is disabled, the help does not change.

Errors, as a notice under the picker until the next choice:

- “Could not save “{name}”. mic-settings cannot write to {folder}. Your settings are still in use.”
- “Could not load “{name}”. {field} in the file is missing or out of range. Nothing changed.” {field} is the
  name in the file, like compressor.ratio, because that is where the user has to look. Without a name it reads
  “A value in the file is missing or out of range.”
- “Could not load “{name}”. The file is gone. Nothing changed.” The profile leaves the list.
- “Could not load “{name}”. The file cannot be read. Nothing changed.”

### Stages

| Control | Kind | Parameter | Range and step | Default |
|---|---|---|---|---|
| “High-pass” | switch row | `highpass_enabled` | | on |
| “Frequency” | slider row | `highpass_hz` | 20 to 300, step 1 | “80 Hz” |
| “EQ” | switch row | `eq_enabled` | | off |
| the four bands | number fields | `eq[0..4]` | below | gain 0 |
| “Compressor” | switch row | `compressor_enabled` | | off |
| “Threshold” | slider row | `threshold_db` | -60 to 0, step 1 | “-18 dB” |
| “Ratio” | slider row | `ratio` | 1 to 20, step 0.5 | “3 : 1” |
| “Attack” | slider row, logarithmic | `attack_ms` | 0.1 to 100, step 0.1 | “5 ms” |
| “Release” | slider row, logarithmic | `release_ms` | 10 to 1000, step 1 | “120 ms” |
| “Makeup” | slider row | `makeup_db` | 0 to 24, step 0.5 | “0 dB” |
| “Limiter ceiling” | slider row | `limiter_ceiling_db` | -12 to 0, step 0.5 | “-1 dB” |
| “Output level” | slider row | `output_gain_db` | -24 to 24, step 0.5 | “0 dB” |

Help lines:

- High-pass: “Cuts rumble below this frequency”
- EQ: “Four bands”
- Compressor: “Evens out loud and quiet speech”
- Under Limiter ceiling and Output level together: “The limiter is always on.”

The details of High-pass, EQ and Compressor are drawn only while their switch is on. Their values are kept while
they are off.

The limiter is the last step of the chain, after the output level. So no setting of the two can push the output
over the ceiling, and nothing here needs a warning.

### EQ bands

A table of `NumberInput` fields without step buttons. Column heads: “Band”, “Frequency, Hz”, “Gain, dB”, “Q”.
Rows: “Low shelf”, “Peak 1”, “Peak 2”, “High shelf”. The default frequencies and Q come from the K669 profile.

| Field | Range | Up and Down change it by | Decimals |
|---|---|---|---|
| Frequency | 20 to 20000 | 1 below 100, 10 below 1000, 100 above | 0 |
| Gain | -18 to 18 | 0.5 | 1 |
| Q | 0.1 to 10 | 0.1 | 2 |

- Up and Down count at once. A typed number counts on Enter or when the field loses focus, so half a number is
  never heard.
- A number out of range becomes the nearest allowed one, and a line under the table says “{Column} goes from
  {min} to {max}.” until the next change. {Column} is the head without its unit: “Gain goes from -18 to 18.”
  The page scrolls so that this line and the field with the focus both show.
- An empty field or a text goes back to the last good number.

## Levels

Five rows. They need no action and take no focus.

| Row | From | Bar | Number |
|---|---|---|---|
| “In” | `input_rms`, `input_peak` | -60 to 0 dB. Fill is RMS, the thin mark is the held peak | RMS, “-18 dB” |
| “Out” | `output_rms`, `output_peak` | the same | the same |
| “Removed” | `removed_db` | 0 to 40 dB, longer is more | “12 dB”, without the minus |
| “Compressed” | `compressor_reduction_db` | 0 to 24 dB, longer is more | “3 dB”, without the minus |
| “CPU” | `frame_cost_ns_last`, `frame_cost_ns_max` | none | “0.21 ms per frame, highest 0.43 ms” |

- Level in dB is `20 * log10(linear)`, never below -60. At -60 the number is “-60 dB” and the bar is empty.
- **Shape before colour.** The bar is one colour. Length, the peak mark and the number carry the level.
- The peak is never lower than the level beside it. After `PEAK_HOLD` the mark and the spoken peak fall with the
  bar.
- **Too loud:** when a peak of “In” reaches 0 dB, its number is replaced by the warning icon and “Too loud” for
  `TOO_LOUD_HOLD`. “Out” never says it: the limiter holds it at the ceiling, and a ceiling of 0 dB is a choice
  and not a fault. Assumed, owner may veto.
- **CPU over the limit:** above 0.5 ms per frame the row shows the warning icon and “0.62 ms per frame, limit
  0.5 ms”, in the compact layout “CPU 0.62 ms, limit 0.5 ms”. It needs no action from the user.
- Compressor off: “Compressed” shows “off”. All three Remove switches off: “Removed” shows “off”. Bypass on: both
  show “off”.

At rest the bars are empty, the numbers read “none”, and one line replaces the CPU row:

| Reason | Line |
|---|---|
| no app uses the microphone | “No app is using the microphone. Turn on the live monitor to see the levels move.” |
| passthrough | “The levels rest while apps get the plain microphone.” |
| no microphone, unplugged, or a silent daemon | “No microphone to measure.” |
| daemon stopped | “The daemon is not running.” |
| a setup step runs | “The audio service is restarting.” Not yet while Windows asks for permission: until the answer nothing has changed, and the levels go on |

In the compact layout line two shows this sentence instead of the numbers.

The other values of the block have their place too. `host_sample_rate_hz`, `host_block_samples` and
`latency_samples` are facts under Setup or Daemon, `host_status` and `passthrough_reason` make the status,
`gpu_status` makes the GPU sentence, and `frames_processed` is only the heartbeat.

## Test

The recorder and the monitor open the microphone the way an app does, on Linux through “Mic (clean)”. So you
hear what apps hear, and the levels move.

### Record and play back

One press records up to 10 s and then plays them back once, by itself. Nothing is kept after that.

| State | Button | Text |
|---|---|---|
| at rest | “Record 10 s” | “Records what apps hear, then plays it back once. The recording is gone after that, or when you close this window.” |
| recording | “Stop” | progress bar and “Recording, 7 s left” |
| playing | “Stop” | progress bar and “Playing, 4 of 10 s” |
| no microphone, unplugged | “Record 10 s”, disabled | “Needs a connected microphone.” |
| daemon stopped | the same | “Needs the daemon.” |
| wrong format | the same | “Needs the microphone at 48,000 Hz.” |
| a setup step runs | the same | “Wait until the setup step is done.” |

- Stop ends it at once, in both halves, and returns to the first state. A recording that was stopped is not
  played.
- While apps get the plain sound, the text of the playing state starts with “This is the plain microphone.”
- The button keeps the focus when its label changes to “Stop” and back.
- The recorder and the live monitor never run together. Starting one ends the other.
- Choosing another microphone ends a recording. Playing goes on.
- Reached by key, the section scrolls into view with its progress bar and its text. After a mouse press the page
  stays where it is, because a page that moves under the mouse loses the click. The label “Stop” shows then that
  it runs.

Errors, in place of the text, with the failed icon, until the next press. The first sentence is “Could not
record.” or “Could not play.”

- Unplugged while recording: “{name} was unplugged. Plug it back in and record again.”
- Microphone busy: “Could not record. Another app holds {name} for itself. Close that app and record again.”
- Windows blocks it: “Could not record. Windows does not let desktop apps use the microphone. Allow it in the
  Windows settings under Privacy & security, Microphone, then record again.”
- Anything else: “Could not record. {name} did not start. Unplug it, plug it back in and record again.”
- No output: “Could not play. {This PC} finds no speakers or headphones. Plug some in and record again.”
- Output unplugged: “Could not play. The speakers or headphones were unplugged. Plug them back in and record
  again.”
- Output busy: “Could not play. Another app holds the speakers or headphones for itself. Close that app and
  record again.”
- Output, anything else: “Could not play. The speakers or headphones did not start. Unplug them, plug them back
  in and record again.”

### Live monitor

Switch row “Live monitor”, help “Plays the microphone to you while this is on. Use headphones, with speakers it
howls.”

- On: the help reads “You hear {name}. Closing this window turns this off.” It does not name the output,
  because the window is not told which one the system chose.
- It is off whenever the window opens.
- Choosing another microphone moves the monitor to it.
- When the microphone leaves while the monitor is on, the monitor comes back with it. In every other case it
  stays off until the user turns it on.
- Disabled in the same states as recording, with the same reasons.

When it stops by itself, an error stands under the row until the next press. It starts with “The live monitor
stopped.” and goes on:

- Microphone unplugged: “{name} was unplugged. It goes on when you plug it back in.”
- No output: “{This PC} finds no speakers or headphones. Plug some in and turn it on again.”
- Output unplugged: “The speakers or headphones were unplugged. Plug them back in and turn it on again.”
- Busy: “Another app holds {name} or the speakers for itself. Close that app and turn it on again.”
- Windows blocks it, or anything else: the sentences for recording, ending in “turn it on again.”

## GPU

Switch row “Use the GPU”, parameter `gpu_enabled`, default off. The help line is the state. It comes from the
switch and from `gpu_status`, which has five values: off, starting, active, not available, fell back to the CPU.
An uninstall turns the switch off, also one in a terminal while the window is open, and the next install leaves it off.
The window also knows what became of the helper, because it starts and ends it. The first line that is true counts:

| State | Switch | When | Help |
|---|---|---|---|
| no GPU here | any, drawn off and disabled | on Linux | “mic-settings uses the GPU only on Windows. The CPU does the work.” |
| helper not ended | off | Windows refused to end the helper | “The GPU is not free, because Windows did not end the GPU helper. Sign out of Windows to free it.” |
| held by another copy | off | the helper that is still there belongs to another copy of the program, which we never end | “The GPU is not free, because the GPU helper of another copy of mic-settings still runs. Sign out of Windows to free it.” |
| freeing | off | starting or active while frames arrive, or the helper may still be there, less than `GPU_FREE` since the switch | “Freeing the GPU. The CPU does the work already.” |
| failed to free | off | the same after `GPU_FREE` | “The GPU is not free yet. Close the apps that use the microphone, then the helper ends too.” |
| GPU freed | off | everything else | “The GPU is free. The CPU does the work.” |
| helper not started | on | the file for the frames or the helper could not be made, and the GPU is not in use | “The GPU helper did not start, so the CPU does the work. Turn this off and on to try again, or unpack the whole download again.” |
| at rest | on | no frames arrive, or the host is in passthrough | “The GPU rests until an app gets the cleaned microphone.” |
| GPU in use | on | active | “GPU in use. Turn this off to free it at once.” |
| GPU not available | on | not available, or never active `GPU_START` after the switch was turned on in this window | “mic-settings cannot use a GPU on this PC. The CPU does the work. You can turn this off.” |
| fell back to CPU | on | fell back to the CPU, off after it was active, or not active again `GPU_START` after another app opened the microphone | “The GPU stopped answering, so the CPU does the work. The sound goes on. Turn this off and on to try again.” |
| starting | on | off or starting, less than `GPU_START` since the switch or the first frame | “Starting on the GPU. The CPU does the work until it is ready.” |
| on, but unknown | on | the same after `GPU_START`, and the switch was on when the window opened | “The GPU is not in use right now. The CPU does the work.” |

- When Windows refuses to start the helper at the next logon, the line of the state goes on with “Windows will not
  start the GPU helper when you sign in. Open this window then to start it.”
- The window starts the helper when the switch goes on, and when it opens with the switch on. Turned off, the helper
  has `HELPER_ENDS` to end by itself, and then the window ends it. Turned on again, it is always a new helper.
- A window that closes in that time ends the helper at once. One that opens with the switch off looks for a helper that
  an earlier window left behind. It says “The GPU is free” meanwhile, unless that takes longer than `GPU_FREE`.
- “Not available” and “fell back” show at once when the host reports them. The times only cover a host that says
  nothing.
- Starting after active means that another app opened the microphone. The sentence starts over at “Starting”.
- A host writes off when it stops. If it ends without that, no more frames arrive, and its last status no longer counts.
- The switch works at once and asks nothing. Turning it off is the one press that frees the GPU.
- “Not available”, “fell back”, “failed to free”, “helper not started”, “helper not ended”, “held by another
  copy” and the sentence about the next logon carry the warning icon before the text.
- Turning it on or off never stops the sound, so there is nothing to warn about.

## Setup, on Windows

### Installed

Facts, a name and a value each:

| Name | Value |
|---|---|
| “Installed on” | the microphone |
| “Added delay” | `latency_samples` in ms, “20 ms” |
| “Format” | “48,000 Hz, blocks of 480 samples” |
| “Protection” | only when we lowered it: “Lowered for the Windows audio process. Uninstall puts the old value back.” |

| “Version” | only when Windows runs another version than this window: “Windows runs another version than this window. Repair replaces it.” |

“Installed on” is left out while the registration is gone, on another port or not finished. The status says it then.
Delay and format read “known once an app uses the microphone” until the first frame.

Buttons: “Repair…”, “Uninstall…”. Without a connected microphone Repair is disabled, with the help “Plug in a
microphone first.” under the buttons. Uninstall still works. Under them:

> “You can also uninstall without this window. Run this in PowerShell, opened as administrator:”
> `& "{full path of the program}" uninstall`
> “Copy command”

The copied text is exactly the shown text. After the press the button reads “Copied” for `COPIED`.

### Not installed

> “Installing changes the sound system of this PC. The next step shows what changes and how to undo it, before
> anything happens.”
> “Install…”

### The four questions

`AlertDialog`, `DIALOG_WIDTH` wide. The focus starts on “Cancel”, so Enter alone never changes the PC. Escape
cancels. The page behind stays as it is.

The body is one text, because Kit reads only that to a screen reader when the question opens. A point is a line of
its own with a “•” before it. An empty line stands before the first point and after the last one, so the three parts
can be told apart. A question that is higher than the window scrolls, and its buttons stay.

**Install.** Title “Install on “{name}”?”

> “This changes the sound system of the whole PC:”
>
> - “It adds an audio effect to this microphone. Every app that uses the microphone gets the cleaned sound.”
> - “If Windows does not load the effect, it lowers a protection setting of the Windows audio process
>   (DisableProtectedAudioDG). What that does to protected video and to anti-cheat is not tested.”
> - “It restarts the audio service. All sound stops for a few seconds, also in calls and games.”
>
> “To undo all of it, press Uninstall under Setup, or run mic-settings uninstall in a terminal opened as
> administrator.”
>
> “Windows asks for your permission next.”

Buttons “Cancel”, “Install”. When checks S1-7 and S1-8 in `docs/CHECKS.md` are ticked, their result replaces
the sentence about protected video and anti-cheat.

**Repair.** Title “Repair on “{name}”?”

> “This registers the audio effect on this microphone again. Your settings and profiles stay.”
>
> - the second and the third point of Install
>
> “To undo it, press Uninstall under Setup.”
>
> “Windows asks for your permission next.”

Buttons “Cancel”, “Repair”.

**Uninstall.** Title “Uninstall from “{name}”?”

> - “Every app gets the plain microphone again.”
> - “The old Windows settings come back from the backup, the protection setting included.”
> - “The audio service restarts. All sound stops for a few seconds, also in calls and games.”
>
> “Your settings and profiles stay on this PC. Windows asks for your permission next.”

Buttons “Cancel”, “Uninstall”. Not primary.

**Move.** Title “Move to “{name}”?”

> “mic-settings cleans one microphone at a time. It is removed from {other} and installed on {name}.”
>
> - the second and the third point of Install
>
> “To undo all of it, press Uninstall under Setup. Windows asks for your permission next.”

Buttons “Cancel”, “Move”.

### While a step runs

The pressed button shows Kit's loading state and keeps the focus, also when it is the one in the status. The
other setup buttons, Remove, Tone, Test and GPU are disabled. The status shows line 1 or 2 of `window.md`. After
`SETUP_SLOW` a line under the buttons says “This takes longer than usual. Leave the PC on.”

### Results

One notice under the buttons, until the next press, until the window closes, or until Windows reports another install
than right after the step. So “Installed.” never stands beside “Removed by an update”. It is spoken when it appears.

| Result | Icon | Text |
|---|---|---|
| installed | good | “Installed. Apps that already use the microphone may need to stop and start it.” |
| repaired | good | “Repaired. Apps that already use the microphone may need to stop and start it.” |
| uninstalled | good | “Uninstalled. Every app gets the plain microphone again.” |
| moved | good | “Moved to {name}.” |
| protection lowered on the way | good, added to the text | “Windows did not load the effect at first, so the protection setting was lowered.” |
| permission refused | info | “Nothing changed. Windows did not get your permission. Press {button} to try again.” |
| failed, everything put back | failed | “Could not {verb}. {reason} Everything is back as it was.” |
| a repair or a move failed, everything put back | failed | “Could not {verb}. {reason} Every app gets the plain microphone again.” The old install is taken away before the new one starts, so putting back ends without one. |
| failed, not everything put back | failed | “Could not {verb}. {reason} Some changes are still in place. Press Uninstall to put the old settings back.” |
| uninstall failed | failed | “Could not put everything back. {reason} Run the command below in PowerShell, opened as administrator. The backup is in {folder}.” |
| no sound service | failed | “The Windows audio service did not start again, so this PC has no sound. Press Uninstall. If that does not help, restart the PC.” |
| failed before it touched anything | failed | “Could not {verb}. {reason} Nothing changed.” |
| some services stay down after install, repair or move | warning, added to the text | “Some Windows services did not start again. Restart the PC.” |
| uninstalled, protection still lowered | warning | “Uninstalled. Every app gets the plain microphone again. The protection of the Windows audio process is still lowered, and nothing says who lowered it. If no other program needs that, delete the value DisableProtectedAudioDG in HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio.” |
| uninstall found nothing | info | “Nothing was installed, so nothing was removed.” |
| the step ended without a result | failed | “The step ended without an answer. The status at the top says how things stand now.” |

{verb} is “install”, “repair”, “uninstall” or “move”. {reason} is one of:

- “Windows does not load the effect, even with the protection setting lowered.”
- “A file is missing next to the program. Unpack the whole download again.”
- “Windows refused a change in the registry.”
- “{name} was unplugged.”
- “The backup of the old settings could not be written, so nothing was touched.”
- “Another install, repair or uninstall is still running.”
- “Nothing is installed any more.”
- “The microphone sends no sound.”
- “{name} does not run at 48,000 Hz. Set its format to 48000 Hz in the sound settings.”
- “Windows keeps no audio effects for {name}.”
- “A Windows service did not stop or start in time.”
- “The saved settings or the settings file cannot be used.”
- “The GPU helper of another copy of mic-settings still runs. Sign out of Windows to end it.”
- “Windows answered one of the steps with an error.”
- “mic-settings could not find out whether Windows loads the effect.” The protection setting is then not lowered.

After a failure that leaves changes in place “Uninstall…” is drawn, also on the first-use page.

## Daemon, on Linux

Facts:

| Name | Value |
|---|---|
| “Daemon” | “Running”, “Stopped”, “Failed” or “Not set up” |
| “Source” | “Mic (clean)” |
| “Added delay” | as on Windows |
| “Format” | as on Windows |

Under them one sentence and one command with “Copy command”:

| State | Sentence | Command |
|---|---|---|
| running, but off at login | “It runs now, but it does not start by itself when you log in. With mic-settings.service in ~/.config/systemd/user, this turns that on:” | `systemctl --user enable mic-settings` |
| running | “It starts by itself when you log in. To stop it and turn that off, run:” | `systemctl --user disable --now mic-settings` |
| stopped | “Start it with:” | `systemctl --user start mic-settings` |
| failed | “The daemon ended with an error. See why with:” | `journalctl --user -u mic-settings -n 50` |
| not set up | “Copy mic-settings.service from the download to ~/.config/systemd/user, then run:” | `systemctl --user enable --now mic-settings` |

“Failed” shows line 9 of the status with the title “Daemon failed” and the sentence “The daemon ended with an
error. Apps cannot use “Mic (clean)” until it runs again. Start it with the command below.”

A daemon that runs without a usable microphone is “Running” here. Why it is silent stands only in the status, line 10a
of `window.md`.

The window asks systemd and the lock file of the daemon every `LOOK_AGAIN`. It starts and stops nothing itself.
