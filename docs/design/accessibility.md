# Keyboard and screen readers

This page is about the main window. The recorder has its keys, focus order, names and spoken lines in
[recorder.md](recorder.md), and follows the rules here.

Everything works with Tab, the arrows, Enter, Space and Escape. There are no shortcuts to learn, and no
shortcut works outside the window.

## Keys

| Where | Key | Does |
|---|---|---|
| anywhere | Tab, Shift+Tab | next and previous control. The last one leads to the first, so Shift+Tab from the top reaches Setup |
| switch | Space, Enter | turns it on or off |
| button | Space, Enter | presses it |
| picker | Up, Down, Enter, Space | opens the list, moves in it. Enter chooses, Escape closes without a change |
| label list of the recorder | Up, Down | chooses the next label at once |
| slider | Left and Down, Right and Up | one step |
| slider | Page Down, Page Up | ten steps |
| slider | Home, End | lowest and highest value |
| number field | Up, Down | one step of `sections.md` |
| number field | Enter | uses the typed number |
| dialog | Tab | stays inside the dialog |
| dialog | Escape | cancels, the focus goes back to the button that opened it |
| dialog | Enter | presses the button that has the focus. That is Cancel when a question opens |
| window | Alt+F4, or what the desktop uses | closes the window |

Nobody binds Tab: Kit's `Root` does. A control that gets the focus by key scrolls into view, with `GAP_LABEL`
free above and below it.

## Focus order

The order is the reading order. Numbers in brackets exist only while their stage is on.

1. Microphone
2. the button in the status, when there is one
3. Bypass
4. Keyboard, Mouse, Hiss and fans, Strength
5. Profile, Save as
6. High-pass, [Frequency]
7. EQ, [Low shelf: frequency, gain, Q. Then the same for Peak 1, Peak 2 and High shelf]
8. Compressor, [Threshold, Ratio, Attack, Release, Makeup]
9. Limiter ceiling, Output level
10. Record 10 s, or Stop
11. Live monitor
12. Use the GPU, on Windows
13. Windows: Repair, Uninstall, Copy command. Linux: Copy command

A disabled control is not in the order. If it becomes disabled while it has the focus, it keeps the focus until
the next Tab.

The levels take no focus. A screen reader finds them after Setup, in its own reading mode. The buttons of the
title bar take no focus, as in other Windows programs.

**Where the focus goes**

| When | Focus |
|---|---|
| the window opens | nowhere, the first Tab goes to Microphone |
| the window opens and nothing is installed | “Install…” |
| a question opens | “Cancel” |
| Save profile opens | the field “Name” |
| a setup step runs | stays on the pressed button, also on the one in the status |
| the install worked | Bypass |
| the install failed and left changes in place, and the page no longer shows “Install…” | “Uninstall…” |
| the uninstall worked | “Install…”. While Windows does not list the microphone it is closed, and the focus waits on Microphone |
| the button in the status goes away while it has the focus | Bypass, or Microphone when Bypass is disabled |
| a setup step ends and the focus goes to Bypass | in the compact layout the page scrolls to its top, so the status shows too |
| a stage closes | stays on its switch |
| Record turns into Stop, or Stop into Record | stays in place |

The focus never moves because a status or a level changed.

**The ring** is Kit's: the edge of the control in `ring`, with a halo of 3 px. On a switch row it is around the
track. It shows for keyboard focus only. The page leaves 1 rem at both sides and `GAP_LABEL` above and below, so
it is never cut off, also not at the edge of the scrolled page.

## Names

The spoken name contains the visible label. The help line of a switch row is its description, spoken after the
state. Units are words in names, because a slider only reports its number.

| Control | Role | Spoken name | Value |
|---|---|---|---|
| microphone picker | combo box | “Microphone” | the shown text |
| Bypass | switch | “Bypass” | on, off |
| Keyboard | switch | “Remove keyboard” | on, off |
| Mouse | switch | “Remove mouse” | on, off |
| Hiss and fans | switch | “Remove hiss and fans” | on, off |
| Strength | slider | “Strength in percent” | 0 to 100 |
| profile picker | combo box | “Profile” | the shown text |
| Save as… | button | “Save as, profile” | |
| High-pass | switch | “High-pass” | on, off |
| its slider | slider | “High-pass frequency in hertz” | 20 to 300 |
| EQ | switch | “EQ” | on, off |
| band fields | spin button, and the text field in it under the same name | “{Row}, frequency in hertz”, “{Row}, gain in decibels”, “{Row}, Q” | the number |
| Compressor | switch | “Compressor” | on, off |
| its sliders | slider | “Threshold in decibels”, “Ratio to one”, “Attack in milliseconds”, “Release in milliseconds”, “Makeup in decibels” | the number |
| Limiter ceiling | slider | “Limiter ceiling in decibels” | -12 to 0 |
| Output level | slider | “Output level in decibels” | -24 to 24 |
| Record 10 s | button | “Record 10 s” | |
| Stop | button | “Stop recording” or “Stop playing” | |
| recording progress | progress bar | “Recording” or “Playing” | percent |
| Live monitor | switch | “Live monitor” | on, off |
| Use the GPU | switch | “Use the GPU” | on, off |
| Install…, Repair…, Uninstall…, Move here… | button | the label without the dots | |
| Open sound settings… | button | “Open sound settings” | |
| Restore settings | button | “Restore settings” | |
| Copy command | button | “Copy uninstall command” on Windows, “Copy {what it does} command” on Linux: start, start at login, stop, restart, set up, show log | |
| question | alert dialog | its title | its whole body is the description, points included |
| facts under Setup and Daemon | list, one item a row | “How it is set up”, and “{name}: {value}” for a row | |
| Save profile | dialog | “Save profile” | |

- Every section is a group with its label as the name, and the label is a heading of level 2.
- The number beside a slider or in a level row is drawn with `Text::new_inaccessible`, so nothing is read twice.
- Sentences are `text!`, because a plain string reaches no reader. The body of a question is the
  exception: Kit takes one plain text as the description and draws it. If Narrator stays silent about it in M5-24, the
  sentences go into the dialog as `text!` instead.
- In the EQ the column heads and row labels are not read. The field names carry both.
- A disabled control says that it is disabled. Switches and Record also give the reason as the description.

## What is spoken by itself

Five `LiveRegion`s in the main window and three in the recorder, all polite: they wait until the reader is done.
Each one is invisible and sits beside the visible text, which is a `Role::Status`. So the text on screen can
change without being spoken.

| Region | Speaks |
|---|---|
| status | title and sentence, when the state changes. “Ready” and “Cleaning” change into each other without speech, or every call would talk |
| tone | the errors of the profile picker, and the range line of the EQ |
| setup result | the result text. On Linux it stays silent, the status speaks |
| GPU | the sentences of “GPU in use”, “GPU freed”, “not available”, “fell back”, “failed to free”, “helper not started”, “helper not ended” and “held by another copy”, when the state changes, and the one about the next logon |
| recorder | the status, the chosen label and the result. Nothing while a take runs, because the microphone would hear the reader |
| test | “Recording”, then “Recording done. Playing”, then “Playing done”. “Recording done” when it is stopped before that. And the errors of both. Never the seconds |

## Levels for a screen reader

Each row is one element with `Role::Meter`, a name and a text value. It has no numeric value: a reader would
say a bare number or a percentage, and “-18 percent” is wrong. The value changes every `METER_SPOKEN`, in whole
decibels, and is never spoken by itself.

| Row | Name | Value |
|---|---|---|
| In | “Level in” | “minus 18 decibels, peak minus 9” |
| Out | “Level out” | “minus 17 decibels, peak minus 10” |
| In, too loud | “Level in” | “too loud, peak 0 decibels” |
| Removed | “Removed noise” | “12 decibels” |
| Compressed | “Compressed” | “3 decibels” |
| CPU | “CPU per frame” | “0.21 milliseconds, highest 0.43” |
| switched off | the same name | “off” |
| at rest | the same name | “none” |

- The group is called “Levels”. At rest its line of text is read once, after the rows.
- In the compact layout Removed, Compressed and CPU keep their three elements over the one line of text.
- Whether Narrator and Orca say the text value is not checked. M5-4 in `docs/CHECKS.md` covers it. If one of them
  stays silent, put the value into the name, “Level in, minus 18 decibels”.

## For the UI batch to prove

- A test opens the window, walks the focus order above by Tab and compares role and name of every control.
- A test reaches each of the seven tasks by keyboard alone: pick a microphone, Bypass, a Remove switch, one EQ
  band, record and play, the GPU switch, open and cancel Uninstall.
- By eye: the ring on every control in light and dark, and at 480 x 480.
