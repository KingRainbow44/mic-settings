# Tokens

Colours are roles of the Kit theme, read with `cx.theme()`. Sizes and times that Kit does not have are
constants in one file, `tokens.rs`, under the names below. No other number appears in UI code.

## Colours

Kit has the role names. "Used for" is complete: a colour is used for nothing else.

| Role | Light | Dark | Used for |
|---|---|---|---|
| `background` | `#FAFAFA` | `#121212` | the window |
| `popover` | `#FFFFFF` | `#232323` | dialogs, open pickers |
| `foreground` | `#141414` | `#EDEDED` | text, slider fill, meter fill |
| `muted_foreground` | `#5A5A5A` | `#A0A0A0` | section labels, help lines, fact names, the body of a question as Kit draws it |
| `border` | `#DADADA` | `#303030` | hairlines between sections, never the edge of a control |
| `input` | `#8F8F8F` | `#707070` | edge of buttons, pickers, fields and meters |
| `switch` | `#8F8F8F` | `#707070` | track of a switch that is off |
| `primary` | `#C81E2A` | `#FF5A5F` | track of a switch that is on, the one primary button, recording progress. In the recorder the chosen label and the dot of a running take |
| `primary_foreground` | `#FFFFFF` | `#2A0204` | text on the primary button |
| `ring` | `#C81E2A` | `#FF5A5F` | keyboard focus |
| `success` | `#1B6E40` | `#5CCB8A` | icon of a good status, and of a label that has its minutes |
| `warning` | `#8F5400` | `#F5B14C` | icon of a status that needs a hand |
| `danger` | `#141414` | `#EDEDED` | icon and text of a failed action. It is the ink, so icon and words carry it |

Not used: `info`, the chart colours, the danger button, gradients, shadows other than those of Kit's overlays.

**Accent budget.** Red shows on switches that are on, on one primary button at most, on recording progress and
on the focus ring. In the recorder it shows on the chosen label and the dot of a running take. Sliders take
`.bg(cx.theme().foreground)`, because the theme alone would paint them red.

## Contrast

Computed from `theme.json` with the WCAG formula. Text needs 4.5, a control edge or icon needs 3.

| Pair | Light | Dark | Needs |
|---|---|---|---|
| `foreground` on `background` | 17.65 | 16.00 | 4.5 |
| `foreground` on `popover` | 18.42 | 13.42 | 4.5 |
| `muted_foreground` on `background` | 6.61 | 7.16 | 4.5 |
| `muted_foreground` on `popover` | 6.90 | 6.01 | 4.5 |
| `primary_foreground` on `primary`, rest | 5.71 | 6.20 | 4.5 |
| the same, hover and pressed | 6.72 and 7.66 | 6.80 and 7.42 | 4.5 |
| default button text on the page, rest, hover, pressed | 17.65, 10.62, 8.41 | 11.57, 8.72, 6.49 | 4.5 |
| default button text in a dialog, rest, hover, pressed | 18.42, 10.90, 8.55 | 9.70, 7.63, 5.99 | 4.5 |
| `input` on `background` and `popover` | 3.10 and 3.23 | 3.78 and 3.17 | 3 |
| `switch` on `background` | 3.10 | 3.78 | 3 |
| switch thumb on the track, off and on | 3.23 and 5.71 | 3.17 and 5.15 | 3 |
| `primary` on `background` | 5.47 | 6.14 | 3 |
| `ring` on `background` and `popover` | 5.47 and 5.71 | 6.14 and 5.15 | 3 |
| `success` on `background` | 6.00 | 9.25 | 3 |
| `warning` on `background` | 5.86 | 10.06 | 3 |

- Kit mixes the default button's fill from `input`. Its rows were computed as plain alpha over the ground, so
  the UI batch measures them once in a real window.
- **Do not use Kit's danger button.** Pressed in the dark dialog its text drops to about 4.0. Uninstall is a
  default button.
- In `theme-contrast.json` the muted text reaches 7.73 and 8.44 on the window, and the hairlines 3.10 and 3.78.

## Type

| Token | Kit helper | Weight | Used for |
|---|---|---|---|
| status title | `text_xl` (20 px) | 600 | the status title, once in the window |
| bypass label | `text_base` (16 px) | 600 | “Bypass” and dialog titles |
| row label | `text_sm` (14 px) | 500 | labels of switch rows, buttons |
| body | `text_sm` (14 px) | 400 | sentences, slider labels, picker text |
| caption | `text_xs` (12 px) | 400 | help lines, column heads, level values, and every sentence of the recorder |
| section label | `text_xs` (12 px) | 600 | the label under each hairline |

- Geist for everything. Geist Mono for slider values, number fields, level values and commands.
- Line height `LINE` 1.25, and `PROSE_LINE` 1.45 for sentences of more than one line.
- Two text colours: `foreground` and `muted_foreground`. There is no display line in this window.
- The recorder has the same type. The length of a running take is as large as the status title, in Geist Mono.

## Sizes

In rem, 16 px each at the default font size.

| Token | Value | What it is |
|---|---|---|
| `WINDOW_WIDTH` | 30 | default and smallest width |
| `WINDOW_HEIGHT` | 54 | default height, or the free height of the screen minus `SCREEN_MARGIN` if that is less |
| `SCREEN_MARGIN` | 2 | kept free above and below the window on a low screen, both together |
| `WINDOW_MIN_HEIGHT` | 30 | smallest height |
| `COMPACT_BELOW` | 44 | window height under which the compact layout applies |
| `COLUMN_WIDTH` | 28 | the content column. A wider window centres it |
| `PAGE_INSET` | 1 | left and right of the column |
| `ROW_MIN` | 2.5 | a switch row |
| `BYPASS_ROW` | 4 | the Bypass row |
| `VALUE_ROW` | 2 | a slider row |
| `LEVEL_ROW` | 1.5 | a level row |
| `LABEL_COL`, `VALUE_COL` | 7, 5 | columns of slider rows and level rows. The bar takes the rest |
| `SHORT_LABEL_COL` | 2 | the label of a level in the compact layout, where In and Out share a line |
| `BAND_COL` | 5.5 | first column of the EQ. Three equal columns take the rest |
| `GAP_PART` | 0.25 | a label and its help line |
| `GAP_LABEL` | 0.5 | a section label and its first row, a button and the text under it, the rows of the EQ |
| `GAP_ROW` | 0.75 | columns of a row, the icon and its text |
| `GAP_GROUP` | 1 | groups inside a section |
| `SECTION_TOP`, `SECTION_BOTTOM` | 0.75, 1.5 | between the hairline and its section |
| `STATUS_ICON` | 1.25 | the icon of the status and of a notice |
| `METER_HEIGHT` | 0.5 | bar of a meter |
| `DIALOG_WIDTH` | 27 | every dialog |

Only in the recorder, see [recorder.md](recorder.md):

| Token | Value | What it is |
|---|---|---|
| `RECORDER_WIDTH` | 22 | default and smallest width |
| `RECORDER_HEIGHT` | 42 | default height |
| `RECORDER_MIN_HEIGHT` | 19.5 | smallest height |
| `RECORDER_SMALL_BELOW` | 41 | window height under which the small layout applies |
| `RECORDER_COLUMN` | 20 | the content column |
| `RECORDER_CORNER` | 1 | between the window and the corner of the screen |
| `LABEL_ROW` | 1.75 | a row of the label list |
| `MINUTES_COL`, `TAKES_COL` | 5, 2.5 | the two columns of numbers in it |
| `DONE_ICON` | 1 | the check at the end of it, and the icon of a notice here |
| `RECORD_DOT` | 0.75 | the dot of a running take, in a slot of `STATUS_ICON` |

- Radius is `cx.theme().radius` (6 px) for controls and `radius_lg` (10 px) for dialogs. Meters have none, so
  they never look like sliders.
- Controls use Kit's medium size. Bypass uses the track of Kit's large switch: 44 x 24 px, thumb 20 px. Every
  other track is 36 x 20 px, thumb 16 px.
- Pixels only for hairlines and for these: `METER_EDGE` 1, `PEAK_MARK` 2, `TRACK_WIDTH` 36, `TRACK_HEIGHT` 20,
  `LARGE_TRACK_WIDTH` 44, `LARGE_TRACK_HEIGHT` 24, `TRACK_INSET` 2 between a track and its thumb.
- A bar is drawn again only when it moved by `BAR_STEP_DB`, 0.25 dB. The eye sees no smaller step on this width.

## Times

| Token | Value | What it is |
|---|---|---|
| `METER_FRAME` | 50 ms | how often a moving bar is drawn |
| `METER_NUMBER` | 250 ms | how often the number beside it changes |
| `METER_SPOKEN` | 1 s | how often the value for a screen reader changes |
| `METER_FALL` | 20 dB per second | how fast a bar falls. It rises at once |
| `PEAK_HOLD` | 1.5 s | how long the peak mark stays |
| `TOO_LOUD_HOLD` | 3 s | how long “Too loud” stays |
| `HEARTBEAT_LOST` | 1 s | no new frame for this long means that no app is using the microphone |
| `STATUS_SETTLE` | 300 ms | a new status must hold this long before it shows |
| `GPU_START` | 15 s | how long “Starting” may show. The first load of a network took 9.1 s |
| `GPU_FREE` | 2 s | how long “Freeing” may show |
| `HELPER_ENDS` | 500 ms | how long the GPU helper gets to end by itself before the window ends it |
| `SAVE_AFTER` | 500 ms | how long the controls rest before the settings go to disk. The sound has them at once |
| `SAVE_AGAIN` | 5 s | when a write that failed is tried again |
| `LOOK_AGAIN` | 1 s | how often an idle window looks for a new state file |
| `SETUP_LOOK` | 5 s | how often the window asks Windows how the install stands |
| `COPIED` | 2 s | how long a copy button reads “Copied” |
| `SETUP_SLOW` | 30 s | when a running setup step says that it is slow |

Only in the recorder:

| Token | Value | What it is |
|---|---|---|
| `PRESS_MARGIN` | 1 s | left out of a take before and after a press |
| `TAKE_LEAST` | 5 s | a shorter take is not saved |
| `PRESS_RUN` | 7 s | presses closer than this belong together. `PRESS_MARGIN` + `TAKE_LEAST` + `PRESS_MARGIN` |
| `MEMORY` | 5 min | how much unsaved sound is kept |
| `KEEP_LENGTHS` | 15 s, 1 min, 5 min | the three stretches |
| `TAKE_LONGEST` | 360 min | a longer take ends by itself, `MAX_MINUTES` of the terminal command |
| `SILENT_AFTER` | 3 s | how long silence lasts before it is said |
| `MINUTES_ASKED` | 15, 10, 5, 15, 10, 3 | minutes per label: typing, mouse, room, speech, keep, speech_typing_test |
| `TAKES_NEEDED` | 2 | fewer takes than this give a hint |

Motion comes from `cx.theme().motion_tokens()`: `spring_control` for a stage that opens, the switch, hover and
the progress bar as Kit has them. A stage closes at once, so Tab never lands in a control that is on its way out.
Nothing else moves. With reduced motion, a stage opens at once and the meters are drawn every
`METER_NUMBER` without the fall. Nothing is drawn while the window is hidden or minimized.

## Control styles

- **Switch row.** The row is the switch: label and help left, track right, pressable over its full width. The
  focus ring sits on the track.
- **Slider row.** Label, slider, value. The value is read-only text and shows every step while you drag.
- **Buttons.** Kit's default button everywhere. Primary only for “Install…” on the first-use page and for the
  confirming button of Install, Repair, Move, Save and Load. A row of buttons has 0.5 rem between them.
- **Notice.** Icon, then a sentence, then a button if there is one. No box and no fill: the signature allows no
  cards. Icons are `CircleCheck`, `TriangleAlert`, `CircleX` and `Info` from Kit's default set. Nothing else in
  the window has an icon, apart from what Kit draws itself. The recorder adds the dot of a running take.
- **Disabled.** Kit's look. Switches, the profile picker and Record give the reason in their help line. A slider
  and a number field have no help line and Kit's slider takes no description, so they only look disabled. The
  switch above them and the status say why. The page disables as little as it can, because a setting made now
  also counts later.
- **Inactive window.** The title in the title bar turns `muted_foreground` and a primary button is drawn as a
  default one. Levels go on.
