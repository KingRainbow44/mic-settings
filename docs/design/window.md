# The window

One window, one page. It writes settings and shows levels. The sound does not run through it.

## Layout

```
+------------------------------------------------+
| mic-settings                          _  []  x |  title bar, 34 px
+------------------------------------------------+
| Microphone                                     |  head, stays
| [ Microphone (FIFINE K669)                 v ] |
| (/) Cleaning                                   |
|     Apps get the cleaned microphone. You can   |
|     close this window, the cleaning goes on.   |
|------------------------------------------------|
| Bypass                                  ( o  ) |
| Apps get the plain microphone while this is on.|
|------------------------------------------------|
| Remove                                         |  page, the only part
|  ...                                           |  that scrolls
| Tone / Test / GPU / Setup                      |
|------------------------------------------------|
| Levels                                         |  levels, stay
| In          [##########   | ]           -18 dB |
| Out         [###########  | ]           -17 dB |
| Removed     [####           ]            12 dB |
| Compressed  [##             ]             3 dB |
| CPU         0.21 ms per frame, highest 0.43 ms |
+------------------------------------------------+
   1        28 rem column                      1
```

Heights below are measured in the sketch with Geist, at 16 px. They follow the content and are not set.

| Region | Default, 480 x 864 | Smallest, 480 x 480 |
|---|---|---|
| Title bar | 34 | 34 |
| Head | about 225 with a two-line status | scrolls with the page |
| Page | the rest, about 435 | the rest, about 385 with the head in it |
| Levels | about 170 | about 60, two lines |

- **Default:** `WINDOW_WIDTH` x `WINDOW_HEIGHT`, less when the screen is lower. The page needs scrolling with
  every stage open, and none of the first tasks (status, Bypass, Remove) does.
- **Compact,** when the window is lower than `COMPACT_BELOW`:
  - The head becomes the first block of the page and scrolls with it. Only the title bar and the levels stay.
  - The levels are two lines. Line one holds In and Out side by side, each with bar and number. Line two is
    “Removed 12 dB, compressed 3 dB, CPU 0.21 ms”. The label “Levels” is dropped, its name stays for screen
    readers.
- **Wider:** the column keeps 28 rem and sits in the middle. The scrollbar is at the edge of the window.
- The window can be resized. Its size and place are not remembered. The smallest size keeps everything
  reachable, so nothing is hidden at any size.
- The hairline above a section belongs to that section. The head has one above Bypass, the levels have one on
  top. No other lines and no boxes.
- In the default layout the line above Remove belongs to the head and stays when the page scrolls. So a row that
  is half scrolled away never reads as a part of Bypass. In the compact layout it scrolls with the rest.
  Assumed, owner may veto.
- The section order never changes: Remove, Tone, Test, GPU, Setup.

## Microphone picker

Label “Microphone”, a `Select` over the full column. It lists every connected microphone by the name the system
gives it. A name that does not fit ends in `…` and shows in full in the open list.

| State | The picker shows |
|---|---|
| normal | the chosen microphone |
| chosen one unplugged | “{name}, not connected”. It stays in the list and stays chosen |
| chosen one gone, and the system no longer knows its name | “The chosen microphone, not connected”. Sentences that need {name} say “The chosen microphone” |
| no microphone at all | “No microphone found”, disabled |
| a setup step runs | the name, disabled |

- A microphone that is plugged in or out changes the list at once, also while it is open.
- On Linux “Mic (clean)” itself is never in the list.
- First start: the installed microphone, else the default microphone of the system.

**Picking another one**

- Windows, nothing installed: it only changes which microphone Install will use.
- Windows, installed elsewhere: the status says so and offers the move. Picking alone changes no sound.
- Linux: the daemon captures the new one at once. No question, nothing on the system changes.

## Status

An icon, a title and one or two sentences. `accessibility.md` says when a change is spoken. Some states add one button under the text.

The first line of this list that is true is shown. A new state shows after `STATUS_SETTLE`.

| # | True when | Icon | Title | Sentence | Button |
|---|---|---|---|---|---|
| 1 | Windows, waiting for the permission prompt | info | “Waiting for permission” | “Windows asks whether mic-settings may change this PC. If you do not see the question, look for it on the taskbar.” | the pressed one, busy |
| 2 | Windows, a setup step runs | info | “Installing”, “Repairing”, “Uninstalling” or “Moving” | “The audio service restarts, so all sound stops for a few seconds. Closing this window does not stop this step.” | the pressed one, busy |
| 3 | no microphone is connected and none was chosen | warning | “No microphone” | “{This PC} finds no microphone. Plug one in, it shows up here by itself.” | |
| 4 | the chosen microphone is not connected | warning | “Microphone unplugged” | “{name} is not connected. Plug it back in and the cleaning goes on. Your settings are kept.” | |
| 5 | Windows, not installed on any microphone and no trace of an install | warning | “Not installed” | “Apps get the plain microphone. Install mic-settings on it to clean it for every app.” | |
| 6 | Windows, installed once, but the registration is gone | warning | “Removed by an update” | “Windows no longer runs mic-settings on this microphone. That happens after a Windows or driver update. Apps get the plain microphone until you repair it.” | “Repair…” |
| 7 | Windows, installed on another microphone | warning | “Installed on another microphone” | “mic-settings cleans {other}. Apps get the plain sound of {name}.” | “Move here…” |
| 7a | Windows, the installed microphone sits on another USB port | warning | “Installed on another port” | “{name} is on another USB port now, where Windows does not run mic-settings. Apps get the plain microphone until you repair it.” | “Repair…” |
| 7b | Windows, a setup step was cut short, or it runs outside this window | warning | “Setup not finished” | “A setup step on {installed} is not finished. If none is running right now, press Repair to finish it, or Uninstall under Setup to take it back.” | “Repair…” |
| 8 | Linux, the unit file is missing | warning | “Daemon not set up” | “Copy mic-settings.service from the download to ~/.config/systemd/user, then run the command below.” Under it: `systemctl --user enable --now mic-settings` | “Copy command” |
| 9 | Linux, the daemon does not run | warning | “Daemon stopped” | “Apps cannot use “Mic (clean)” until the daemon runs. Start it with the command below.” Under it: `systemctl --user start mic-settings` | “Copy command” |
| 10 | the window cannot write the settings file | failed | “Settings not saved” | “mic-settings cannot write {path}. Changes here do not reach the sound.” Windows adds “Repair sets the rights again.” Linux adds “Check who owns that folder.” | Windows: “Repair…” |
| 10a | Linux, the daemon runs but cannot use a microphone | warning | “Not cleaning” | “Apps get silence from “Mic (clean)”, because the daemon cannot use the chosen microphone. Pick another one above, or plug it back in.” | |
| 11 | passthrough, wrong format | warning | “Not cleaning” | Windows: “{name} is set to {rate} Hz. mic-settings works only at 48,000 Hz, so apps get the plain microphone. In the sound settings, open this microphone and set its format to 48000 Hz.” Linux: “{name} runs at {rate} Hz. mic-settings works only at 48,000 Hz, so “Mic (clean)” carries the plain microphone. Set default.clock.rate to 48000 in the PipeWire settings, then restart PipeWire.” | Windows: “Open sound settings…” |
| 12 | passthrough, state file missing | warning | “Not cleaning” | “The settings file is missing, so apps get the plain microphone. Restore it from your last settings.” | “Restore settings” |
| 13 | passthrough, state file damaged | warning | “Not cleaning” | “The settings file is damaged, so apps get the plain microphone. Restore it from your last settings.” | “Restore settings” |
| 14 | passthrough, a panic was caught | failed | “Cleaning stopped” | Windows: “mic-settings hit an error and switched itself off. Apps get the plain microphone. Close the apps that use the microphone and open them again. If this comes back, uninstall mic-settings.” Linux: “mic-settings hit an error and switched itself off. “Mic (clean)” carries the plain microphone. Restart the daemon with the command below.” Under it: `systemctl --user restart mic-settings` | Linux: “Copy command” |
| 15 | Bypass is on | info | “Bypassed” | “Apps get the plain microphone because Bypass is on. That stays so when you close this window.” | |
| 16 | `host_status` running, and frames arrive | good | “Cleaning” | “Apps get the cleaned microphone. You can close this window, the cleaning goes on.” | |
| 17 | everything is in place, no frames arrive | good | “Ready” | Windows: “No app is using the cleaned microphone right now. The next one that opens it gets it. You can close this window.” Linux: “No app is using “Mic (clean)” right now. Pick it as the microphone in your app. You can close this window.” | |

Icons: good is `CircleCheck` in `success`, warning is `TriangleAlert` in `warning`, failed is `CircleX` in
`danger`, info is `Info` in `muted_foreground`.

Notes for the builder:

- “{This PC}” is “Windows” or “Linux”. {rate} is `host_sample_rate_hz`, or the format of the microphone itself
  when no app uses it yet.
- 1 and 2 keep the button under the text only when the step was started there. It shows Kit's loading state, like the
  buttons under Setup, and keeps the focus. A step started under Setup shows no button here.
- 6: when another microphone is picked than the installed one, “on this microphone” becomes “on {installed}”. The
  installed one is what Repair works on.
- 7b: a window opened while a step still runs shows this too, because Windows cannot tell the two apart. So the
  sentence does not say that the step failed.
- 10a: the daemon has its own words for its log. They name the device by its technical name, so the window does not
  show them.
- Windows is asked every `SETUP_LOOK` how the install stands, so 6, 7a and 7b show up by themselves.
- 5 and 8 also show while the setup facts are not known and the state file is missing or cannot be opened.
  mic-settings cannot be at work without that file.
- 11 does not wait for an app. The window reads the format of the microphone and says it before the first call.
- “Frames arrive” means that `frames_processed` changed within `HEARTBEAT_LOST`. A `host_status` that says
  running without new frames is old, and counts as 17.
- **17 is normal on Windows.** The effect runs only while an app has the microphone open.
- An app that takes the microphone for itself, in exclusive or raw mode, skips every audio effect. The window
  cannot see that. It shows 17 while that app records, and “cleaned microphone” in its sentence stays true.
- 12 and 13: Restore settings writes the block again from `current.toml`, else from the K669 profile. If an app
  opened the microphone while the file was missing, it needs to open it once more. After the press the status
  shows the good icon, the title “Settings restored” and the sentence “If an app still gets the plain sound, stop
  and start its microphone.” until frames arrive.
- “Open sound settings…” opens `ms-settings:sound`. The words of the Windows page were not checked on build
  26300.
- A step that failed does not appear here. It appears under the button that was pressed, see `sections.md`.

## Bypass

A switch row of `BYPASS_ROW` height, the only large switch.

- Label “Bypass”, help “Apps get the plain microphone while this is on.”
- It works at once and has no question. The delay does not change, so nothing jumps.
- It stays usable in every state with a settings file. Where the state table says disabled, the help line of
  every switch and of the profile picker gives the reason: “Changes cannot be saved right now.” While a setup
  step runs it is “Wait until the setup step is done.”
- It is not part of a profile.

## First use on Windows

In states 1 to 3 and 5, while nothing is installed, the window shows only this:

1. the microphone picker
2. the status
3. the section “Setup” with one primary button, “Install…”

Bypass, Remove, Tone, Test, GPU and the levels are not drawn, because they would control nothing. The focus is
on “Install…” when the window opens. With no microphone the button is disabled with the help “Plug in a
microphone first.”

After the install the whole page appears, the focus goes to Bypass and the status says “Ready” or “Cleaning”. In the
compact layout the page scrolls to its top then, so the status and Bypass both show. The result under Setup is out
of sight there. It is spoken, and it stays until the next press.
After an uninstall the page returns to this form with the result under the button.

On Linux the first use is state 8 or 9 with the full page: settings made now are already the ones the daemon
starts with.

## Closing the window

Closing ends the window, a running test recording and the live monitor. It asks nothing and changes nothing
that an app hears. The window says so in four places and nowhere else: the status sentence, the status while a
setup step runs, the help of the test recording, and the help of the live monitor while it is on.

## Every state in every section

“As set” means that the controls work and their values count as soon as cleaning runs again.

| State | Status | Bypass, Remove, Tone | Levels | Test | GPU | Setup or Daemon |
|---|---|---|---|---|---|---|
| no microphone | 3 | as set | rest | disabled | as set | Install and Repair disabled, Uninstall works |
| unplugged | 4 | as set | rest | stops, then disabled. A live monitor comes back with the microphone | as set | the same |
| wrong format | 11 | as set | rest | disabled | as set | works |
| not installed | 5 | not drawn | not drawn | not drawn | not drawn | Install |
| removed by an update | 6 | as set | rest | works, plain sound | as set | Repair, Uninstall |
| installed elsewhere | 7 | as set, they count for {other} | the levels of {other} | works, plain sound of {name} | as set | “Installed on” names {other} |
| installed on another port | 7a | as set | rest | works, plain sound | as set | Repair, Uninstall |
| setup not finished | 7b | as set | rest | works | as set | Repair, Uninstall |
| daemon silent | 10a | as set | rest | works, silence | as set | command to stop |
| daemon stopped | 9 | as set | rest | disabled | as set | command to start |
| permission refused | as before | as set | as before | works | as set | result under the button |
| recording, playing | 16 | work and are heard in the recording | move | see `sections.md` | works | works, and stops the test |
| bypassed | 15 | work, and count when Bypass is off | In and Out move, Removed and Compressed show “off” | works, plain sound | as set | works |
| GPU in use, freed, failed | not in the status | no change | no change | no change | see `sections.md` | works |
| settings file missing or damaged | 12, 13 | disabled until restored | rest | works, plain sound | disabled | works |
| cannot write settings | 10 | disabled | as they are | works | disabled | works |
| a setup step runs | 1, 2 | disabled | as before while Windows asks, then rest | stops, then disabled | disabled | disabled, busy |
| stopped after an error | 14 | as set | rest | works, plain sound | as set | works |
