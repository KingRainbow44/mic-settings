# The recorder

A second, small window for the owner's recordings for the training. `mic-settings record --window` opens it. It has
the theme, the type and the words of the main window and adds no colour and no font. Designed on 2026-12-27, not
built yet. Every choice here is assumed, owner may veto.

- `--device`, `--out` and `--allow-effects` mean what they mean in the terminal. `--label`, `--minutes` and `--list`
  are refused together with `--window`.
- A **take** is one saved file. Its name, folder and format are those of the terminal command. The time in the name
  is when the sound of the take begins, so two takes of this window never share one. When a take of the terminal has the
  name already, the new one gets “_2” at its end.
- A second start brings the open recorder to the front. It keeps the folder and the microphone it was opened with.
- It may be open beside the main window.

## The window

```
+--------------------------------------+   +--------------------------------------+
| mic-settings recorder            _ x |   | mic-settings recorder            _ x |
+--------------------------------------+   +--------------------------------------+
| (i) Listening         3:12 in memory |   | (o) Recording                   2:14 |
| Listens to {name} while this window  |   | [##########   |  ]            -18 dB |
| is open. What you do not save ...    |   | [ Speech, 12.4 of 15, 14 takes   v ] |
| [##########   |  ]            -18 dB |   | [               Stop               ] |
|--------------------------------------|   | Keep the last  [15 s] [1 min] [5 min]|
| Label                 Minutes  Takes |   | Speech, 4:58                  [Undo] |
| ( ) Typing           15 of 15     3 v|   | a notice, when there is one          |
| ( ) Mouse           4.2 of 10     2  |   +--------------------------------------+
| ( ) Room              5 of 5      1  |                  Small
| (*) Speech         12.4 of 15    14  |
| ( ) Sounds to keep    0 of 10     0  |
| ( ) Talking while typing 3 of 3   1 v|
| Only your voice, with no keyboard ...|
| Best are takes of about the same ... |
|--------------------------------------|
| [               Start              ] |
| Keep the last  [15 s] [1 min] [5 min]|
| Your press stays out of the take ... |
|--------------------------------------|
| Last take                     [Undo] |
| speech_2026-12-27_14-03-22.wav       |
| 4:58, too loud in places             |
+--------------------------------------+
                  Full
```

| | Full | Small |
|---|---|---|
| When | the window is at least `RECORDER_SMALL_BELOW` high | it is lower |
| Size | opens at `RECORDER_WIDTH` x `RECORDER_HEIGHT`, 352 x 672 | down to `RECORDER_WIDTH` x `RECORDER_MIN_HEIGHT`, 352 x 312 |
| Content in the sketch, at 16 px | 641, and 659 with the longest sentence | 270, and 310 with a notice of two lines |
| Status | icon, title, time, sentence, level | the same, the sentence only when something is wrong |
| Label | the six rows and what belongs in the chosen one | a `Select` with “{Label}, {minutes} of {asked}, {n} takes” |
| Start, Stop, Keep the last | yes | yes |
| Text under Keep | yes | the notices only, under the last take |
| Last take | file name, length, Undo | label, length, Undo |

- **Place:** it opens in the lower right corner of the free part of the main screen, `RECORDER_CORNER` from both edges.
  On a lower screen it opens small. Size and place are not remembered.
- **On top:** it stays above other windows on Windows. It is a normal window that is set topmost after it opens. Not
  `WindowKind::PopUp`: that one has no frame, no taskbar button and no place in Alt+Tab, so no key could reach it.
  On Linux it is a normal window, and the desktop decides.
- The title bar has minimize and close, and no maximize. Minimized, it goes on listening and recording.
- The column is `RECORDER_COLUMN` wide and sits in the middle of a wider window. The parts keep the height of their
  longest usual text, so Start stays where it is when a sentence changes. If a text is still too long, the part
  under the title bar scrolls.
- **Small, with a warning:** the sentence of status 4 to 15 takes the place of the label and of “Keep the last”, and
  Start stays, disabled. The sentence of 2 and 17 stands in the place of a notice while there is none.
- All sentences are captions in `foreground`. In `muted_foreground` are only the third line under the labels, the
  standing text under Keep, and “in memory”.

## Controls

| Control | Kind | Does |
|---|---|---|
| the six labels | radio group, in Small a `Select` | chooses the label of the next take. The window opens with the first one that has minutes missing, else with “Typing” |
| “Start” | default button, full width | starts a take |
| “Stop” | the same button | ends the take and saves it |
| “15 s”, “1 min”, “5 min” after “Keep the last” | default buttons, `KEEP_LENGTHS` | saves the last stretch in memory under the chosen label |
| “Undo” | default button | deletes the last take, see below |

- While a take runs, only Stop works. The labels, the three lengths and Undo are disabled.
- A length that is longer than the memory saves what is there.
- The pressed button shows Kit's loading state until the file is written. A key that is held down presses once.
- Red shows on the chosen label and on the dot of a running take, nowhere else. Start is not a primary button.

## Labels

| Row | Folder | Asked | What belongs in it |
|---|---|---|---|
| “Typing” | `typing` | 15 | “Only the keyboard: normal, fast, and as in a game. No talking.” |
| “Mouse” | `mouse` | 10 | “Only the mouse: clicks and the scroll wheel. No talking.” |
| “Room” | `room` | 5 | “The quiet room with its fans. No typing, no clicks, no talking.” |
| “Speech” | `speech` | 15 | “Only your voice, with no keyboard or mouse behind it. The training adds the clicks itself.” |
| “Sounds to keep” | `keep` | 10 | “Dropped things, cups, eating and drinking. No keys and no clicks.” |
| “Talking while typing” | `speech_typing_test` | 3 | “You talk and type at once. Only for listening to the result, the training never hears it.” |

- Column heads: “Label”, “Minutes”, “Takes”. A row reads “{minutes} of {asked}” and the number of takes.
- Minutes and takes are those of the `.wav` files in the folder of the label, also the ones of the terminal. A file
  that cannot be read does not count. The window counts when it opens, after every save and Undo, and when it becomes
  active.
- Minutes are rounded down to a tenth, so a label never looks done before it is.
- A label that has its minutes and its takes shows `CircleCheck` in `success` at the end of the row.

The third line under the labels is the first of these that is true for the chosen one:

| When | Line |
|---|---|
| fewer than `TAKES_NEEDED` takes, and not “Talking while typing” | “Needs 2 takes or more: one is held back to test with.” |
| it has its minutes | “It has its minutes. More does no harm.” |
| else | “Best are takes of about the same length.” |

“Talking while typing” never needs a second take: all of it is only listened to.

## What gets into a take

**A press** is what works this window, from down to up: a mouse button on a control or on the title bar, Tab, Alt, and
Space, Enter, the arrows and Escape while a control that uses them has the focus. Any other key or click does nothing
here, so it is sound like any other, and what he types or clicks into this window can be a take.

Presses less than `PRESS_RUN` apart are one **run**. When the window became active less than `PRESS_RUN` before the first press, the run begins there, so Alt+Tab
counts as well.

| | The sound of the take |
|---|---|
| Start | begins `PRESS_MARGIN` after the press |
| Stop | ends `PRESS_MARGIN` before the run that ends with it |
| Keep | the longest stretch without a press in the last sound of the chosen length, which ends `PRESS_MARGIN` before the run. Of two equal ones the later |
| the microphone went away | ends `PRESS_MARGIN` before the last sound, because pulling a plug is heard |
| the window is closed | as with Stop |

**The memory** holds the last `MEMORY` of one unbroken stream, in RAM only. It starts over, empty, `PRESS_MARGIN` after
the stream starts, or a take is saved or ends. So no sample is in two takes, and a stretch that would reach over a saved
one is cut to what came after it.

A run that saved nothing leaves a hole in the memory, with `PRESS_MARGIN` on both sides. The sound before it and after it
stays, but no take reaches over the hole, because the press would be heard in it. The memory stands still until the
run has been over for `PRESS_RUN`, so there is time to choose a label and then a length.

| What he does | What is saved |
|---|---|
| types for 6 minutes, clicks “Typing”, clicks “5 min” 2 s later | 5:00, up to 1 s before the first click |
| types for 6 minutes, clicks “Typing”, clicks “5 min” 8 s later | 4:52, the part before the first click |
| clicks “Mouse”, clicks around in other programs, clicks “15 s” 15 s after the first click | 0:13, and nothing from before the first click |
| keeps 15 s, clicks “1 min” 20 s later | 0:18, only what is new |
| clicks Start, and Stop 4 s later | nothing, 0:02 is too short |
| clicks Start, comes back with Alt+Tab 60 s later, presses Space 2 s after that | 0:58 |

- **Too short:** less than `TAKE_LEAST` is not saved. `data_prep.py` works on pieces of 10 s and drops a piece of the
  room under 2 s, and one take in five is held out whatever its length. A take of seconds would be a poor test.
- `PRESS_RUN` is `PRESS_MARGIN` + `TAKE_LEAST` + `PRESS_MARGIN`: from then on the sound since a press is a take of its
  own, and that is what Keep may find.
- A take ends by itself at `TAKE_LONGEST`, the limit of the terminal command.
- Known limit: a press in the recorder during a take that does not lead to Stop within `PRESS_RUN` stays in the take.
- Known limit: when Start was pressed by key, the focus is on Stop, and a Space or Enter that is typed into the recorder
  ends the take. A click on Start gives it no focus.

For the builder:

- Read what has arrived before you note where a press is. The rest of its sound comes later, within the margin.
- A running take goes to its file as in the terminal, flushed every second. Hold back the last `PRESS_MARGIN`, and
  everything since a run began, because it may turn out to be the one with Stop.
- `MEMORY` takes 57.6 MB, by calculation: 300 s x 48,000 samples x 4 bytes.
- Lost sound is known only from the count of the stream. Note the place in the memory where the count went up, so a
  kept stretch knows whether it holds one. A gap does not start the memory over.

## Status

An icon, a title, a time, a sentence and the level. The first line that is true is shown, after `STATUS_SETTLE`. Lines 1
to 3 show at once.

| # | True when | Icon | Title | Sentence |
|---|---|---|---|---|
| 1 | Start was pressed, the take has not begun | dot | “Get ready” | “The take begins in 1 s, so your press is not in it.” |
| 2 | a take runs, and is silent for `SILENT_AFTER` | dot | “Recording” | “{Label}. No sound arrives, check whether the microphone is muted.” |
| 3 | a take runs | dot | “Recording” | “{Label}. Press Stop to end and save it.” |
| 4 | no microphone is connected | warning | “No microphone” | “{This PC} finds no microphone. Plug one in, this goes on by itself.” |
| 5 | none fits `--device` | warning | “No microphone” | “No connected microphone has “{device}” in its name. Plug it in, this goes on by itself.” |
| 6 | more than one fits `--device` | warning | “Cannot record” | ““{device}” fits more than one microphone: {names}. Close this window and start it with more of the name.” |
| 7 | no `--device`, and the system has no default | warning | “No microphone” | “No microphone is the default of the system. Set one in the sound settings, this goes on by itself.” |
| 8 | the microphone was there and is gone | warning | “Microphone unplugged” | “{name} is not connected. Plug it back in, this goes on by itself. What was in memory is gone.” |
| 9 | our sound chain is installed on it, without `--allow-effects` | warning | “Cannot record” | the sentence of the terminal, with a capital: “Our sound chain is installed on "{name}", so it would be in the recording. Run mic-settings uninstall first, or add --allow-effects to record it that way.” |
| 10 | Windows does not say whether it is | warning | “Cannot record” | “Windows does not say whether our sound chain is on {name}. This window asks again by itself.” |
| 11 | wrong rate or unknown format | warning | “Cannot record” | the sentence of the terminal, from `describe_rate_problem` |
| 12 | no RAW mode, without `--allow-effects` | warning | “Cannot record” | the sentence of the terminal, from `open_stream` |
| 13 | Windows blocks it | warning | “Cannot record” | “Windows does not let desktop apps use the microphone. Allow it in the Windows settings under Privacy & security, Microphone.” |
| 14 | another app holds it | warning | “Cannot record” | “Another app holds {name} for itself. Close that app, this goes on by itself.” |
| 15 | it did not start, anything else | warning | “Cannot record” | “{name} did not start. Unplug it and plug it back in.” |
| 16 | the stream starts | info | “Opening the microphone” | “{name} is starting.” |
| 17 | silent for `SILENT_AFTER` | warning | “No sound” | “{name} sends only silence. Check whether it is muted.” |
| 18 | else | info | “Listening” | “Listens to {name} while this window is open. What you do not save is only in memory, and gone when you close it. Nothing leaves this PC.” |

- The dot is `RECORD_DOT` wide, in `primary`, in the place of the icon. The title says the same in words.
- **Time:** in 2 and 3 the length of the take, “2:14”, as large as the title. In 17 and 18 what Keep can reach right now,
  “3:12 in memory”. It stands still during a run. Times are minutes and seconds, rounded down.
- 4 to 16 disable Start and the three lengths and empty the memory. The labels and Undo go on working. The window
  looks again every `SETUP_LOOK` and when a device changes. It asks about our chain before every opening of the
  stream. That is enough, because an install restarts the audio service and so ends the stream.
- The microphone is chosen once, as in the terminal. A new default of the system changes nothing afterwards.
- Silent means what it means in the terminal: no sample above 0.0001.

**Level.** One row: bar, peak mark and number of “In” in `sections.md`, without a visible label. “Too loud” with the
warning icon replaces the number for `TOO_LOUD_HOLD` when a sample is at the ceiling, by the same rule as in the
terminal (0.999). In 4 to 16 the bar is empty and the number reads “none”.

## Notices

Under “Keep the last” stands this text, until a press gives a notice:

> “Your press stays out of the take, with 1 s around it. Kept is the longest stretch without a press.”

A notice takes its place until the next press of Start, a length or Undo. In Small it stands under the last take, so
the take and its Undo stay in place. There it has two lines, so four notices are shorter, without the path. A reader
says the long one in both layouts.

| When | Icon | Notice |
|---|---|---|
| Stop, too short | info | “Not saved. {n} s is too short, the training needs 5 s or more.” |
| Keep, too short | info | “Not saved. Only {n} s are new, and the training needs 5 s or more.” |
| saved, but a sample was at the ceiling | warning | “Too loud in places. Lower the gain or move back.” |
| the microphone went away in a take | warning | “{name} went away, so the take ended there.” Too short, it goes on: “It was too short to save.” |
| the take reached `TAKE_LONGEST` | info | “The take reached 6 hours, so it ended there.” |
| the disk refused the file, Start | failed | “Not saved. {This PC} cannot write to {folder}. Check the folder and its free space, then press Start again.” |
| the same, Keep | failed | “Not saved. {This PC} cannot write to {folder}. Check the folder and its free space, then press the length again. The sound is still in memory.” |
| the disk refused more sound in a take | failed | “{This PC} cannot write any more to {folder}, so the take ended there. Free some space before the next one.” |
| Undo failed | failed | “Could not delete {file}. Close the program that has it open, then press Undo again.” |

| In Small | Notice |
|---|---|
| the disk refused the file, Start | “Not saved. Check the folder and its free space, then press Start again.” |
| the same, Keep | “Not saved. Check the folder, then press again. The sound is still in memory.” |
| the disk refused more sound in a take | “The folder takes no more, so the take ended there. Free some space.” |
| Undo failed | “Could not delete it. Close the program that has it open, then press Undo again.” |

- After a refused Keep the run does not end by itself. The sound before it stays until it is saved, a take starts or
  the microphone goes away.
- When the disk refuses the file of Start, everything from that press to the refusal is one hole in the memory.
- What a refused or a too short take left on the disk is deleted. A take that the disk cut off keeps what was flushed.

## Last take and Undo

| When | Full | Small |
|---|---|---|
| nothing saved yet | “Nothing saved yet in this window. Takes go to {folder}.” | “Listens while open. Unsaved sound is only in memory. Nothing leaves this PC.” |
| saved | “{file}”, and under it “{length}” | “{Label}, {length}” |
| undone | “Deleted {file}. Its sound is gone.” | “Deleted. Its sound is gone.” |
| the file was gone already | “{file} is not there any more.” | “It is not there any more.” |

Behind the length, with commas, as far as they are true: “no sound in it”, “too loud in places”, “sound lost once”
or “sound lost {n} times”, “with effects”. The last one is for a take that `--allow-effects` made possible. A take with
any of them is saved all the same, and has the warning icon.

**Undo** deletes the file of the last take that this window saved. {folder} is the full path of `--out`.

- It is there from the save until it is pressed, until the next take is saved, or until the window closes. While a take
  runs it is disabled.
- It asks nothing and the file does not go to the recycle bin. The sound does not come back into memory.
- After it there is no Undo for the take before. Nothing older can be deleted from this window.

**Closing** saves a running take as Stop does, drops the memory and asks nothing.

## Keyboard

| Key | Does |
|---|---|
| Tab, Shift+Tab | the order below |
| Up, Down on the labels | chooses the next one at once. The group is one stop |
| Space, Enter | presses the button |
| Alt+Tab, then Space | starts or stops from another program, as long as the focus was left on Start |

There is no other shortcut, and none works from outside the window.

**Order:** the labels, Start or Stop, 15 s, 1 min, 5 min, Undo. The window opens without a focus.

| When | Focus |
|---|---|
| Start turns into Stop, or back | stays in place |
| a length was pressed | stays on it |
| Undo is pressed, or goes away with the focus | Start |
| the layout changes between Full and Small | the labels hand it to the `Select` and back. A control that is no longer drawn hands it to Start |
| Start gets disabled | keeps it, as in `accessibility.md` |

## Screen reader

| Control | Role | Spoken name | Value |
|---|---|---|---|
| the labels | radio group | “Label” | |
| one label | radio button | “{Label}, {minutes} of {asked} minutes, {n} takes”, then “, done” with the check | chosen or not |
| the labels in Small | combo box | “Label” | the shown text |
| Start, Stop | button | “Start recording”, “Stop recording” | |
| the lengths | button | “Keep the last 15 seconds”, “Keep the last minute”, “Keep the last 5 minutes” | |
| Undo | button | “Undo, delete the last take” | |
| level | meter | “Level” | as “Level in” in `accessibility.md` |

Three polite `LiveRegion`s, as in `accessibility.md`:

| Region | Speaks |
|---|---|
| status | title and sentence of 4 to 15, 17 and 18 when they change. Never a time |
| label | what belongs in the chosen label and the line under it, when another one is chosen |
| result | the notice, then the last take: “Saved. Speech, 4 minutes 58 seconds, too loud in places”, or that it was deleted |

- **Nothing is spoken by itself from the press of Start to the end of the take.** A reader on speakers would be in it.
  The name of the button tells that it runs. Even so, record with headphones.
- “Label” and “Last take” are groups with a heading of level 2. The part with Start is a group named “Record”.

## To prove

- Tests on made-up sound: every row of the table under “What gets into a take”, to the sample. No sample is in two files.
- Tests on the window: focus order, names, the seven tasks by keyboard (choose, start, stop, keep, undo, too short,
  the microphone comes back), both layouts, and that no control changes its place when a take starts.
- By eye: light and dark, 352 x 672 and 352 x 312, and that it stays above other windows and leaves them the focus.
