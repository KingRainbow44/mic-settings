//! The sizes and times of `docs/design/tokens.md`, under the names they have there.

use std::time::Duration;

use gpui_kit::{Pixels, Rems, px, rems};

pub use crate::record::tape::{MEMORY, PRESS_MARGIN};

pub const WINDOW_WIDTH: Rems = rems(30.0);
/// Less when the screen is lower.
pub const WINDOW_HEIGHT: Rems = rems(54.0);
pub const WINDOW_MIN_HEIGHT: Rems = rems(30.0);
/// Kept free above and below the window on a low screen.
pub const SCREEN_MARGIN: Rems = rems(2.0);
pub const COMPACT_BELOW: Rems = rems(44.0);
pub const COLUMN_WIDTH: Rems = rems(28.0);
pub const PAGE_INSET: Rems = rems(1.0);

pub const ROW_MIN: Rems = rems(2.5);
pub const BYPASS_ROW: Rems = rems(4.0);
pub const VALUE_ROW: Rems = rems(2.0);
pub const LEVEL_ROW: Rems = rems(1.5);
pub const LABEL_COL: Rems = rems(7.0);
pub const VALUE_COL: Rems = rems(5.0);
/// The label of a level in a low window, where two share a line.
pub const SHORT_LABEL_COL: Rems = rems(2.0);
pub const BAND_COL: Rems = rems(5.5);
pub const DIALOG_WIDTH: Rems = rems(27.0);

pub const GAP_PART: Rems = rems(0.25);
pub const GAP_ROW: Rems = rems(0.75);
pub const GAP_GROUP: Rems = rems(1.0);
pub const SECTION_TOP: Rems = rems(0.75);
pub const SECTION_BOTTOM: Rems = rems(1.5);
/// Between a label and the control or the rows under it.
pub const GAP_LABEL: Rems = rems(0.5);

pub const STATUS_ICON: Rems = rems(1.25);
pub const LINE: f32 = 1.25;
/// For sentences that can take more than one line.
pub const PROSE_LINE: f32 = 1.45;

pub const TRACK_INSET: Pixels = px(2.0);
pub const TRACK_WIDTH: Pixels = px(36.0);
pub const TRACK_HEIGHT: Pixels = px(20.0);
pub const LARGE_TRACK_WIDTH: Pixels = px(44.0);
pub const LARGE_TRACK_HEIGHT: Pixels = px(24.0);

pub const METER_HEIGHT: Rems = rems(0.5);
pub const METER_EDGE: Pixels = px(1.0);
pub const PEAK_MARK: Pixels = px(2.0);

pub const METER_FRAME: Duration = Duration::from_millis(50);
pub const METER_NUMBER: Duration = Duration::from_millis(250);
pub const METER_SPOKEN: Duration = Duration::from_secs(1);
/// In dB per second.
pub const METER_FALL: f32 = 20.0;
pub const PEAK_HOLD: Duration = Duration::from_millis(1_500);
pub const TOO_LOUD_HOLD: Duration = Duration::from_secs(3);
pub const HEARTBEAT_LOST: Duration = Duration::from_secs(1);
pub const STATUS_SETTLE: Duration = Duration::from_millis(300);
/// How long "Starting" may show, and then "Freeing".
pub const GPU_START: Duration = Duration::from_secs(15);
pub const GPU_FREE: Duration = Duration::from_secs(2);
/// How long the GPU helper gets to end by itself.
pub const HELPER_ENDS: Duration = Duration::from_millis(500);
pub const COPIED: Duration = Duration::from_secs(2);
/// When a setup step says that it is slow.
pub const SETUP_SLOW: Duration = Duration::from_secs(30);
/// How often the window asks Windows how the install stands.
pub const SETUP_LOOK: Duration = Duration::from_secs(5);

/// How long the controls rest before the settings go to disk.
pub const SAVE_AFTER: Duration = Duration::from_millis(500);
pub const SAVE_AGAIN: Duration = Duration::from_secs(5);
/// How often an idle window looks whether there is a new state file.
pub const LOOK_AGAIN: Duration = Duration::from_secs(1);

pub const RECORDER_WIDTH: Rems = rems(22.0);
pub const RECORDER_HEIGHT: Rems = rems(42.0);
pub const RECORDER_MIN_HEIGHT: Rems = rems(19.5);
/// Under this height the recorder has its small layout.
pub const RECORDER_SMALL_BELOW: Rems = rems(41.0);
pub const RECORDER_COLUMN: Rems = rems(20.0);
/// Between the recorder and the corner of the screen.
pub const RECORDER_CORNER: Rems = rems(1.0);
pub const LABEL_ROW: Rems = rems(1.75);
pub const MINUTES_COL: Rems = rems(5.0);
pub const TAKES_COL: Rems = rems(2.5);
pub const DONE_ICON: Rems = rems(1.0);
pub const RECORD_DOT: Rems = rems(0.75);

/// The buttons after "Keep the last". The longest is all of the memory.
pub const KEEP_LENGTHS: [Duration; 3] = [Duration::from_secs(15), Duration::from_mins(1), MEMORY];
pub const SILENT_AFTER: Duration = Duration::from_secs(3);
/// In the order of `Label::ALL`.
pub const MINUTES_ASKED: [u32; 6] = [15, 10, 5, 15, 10, 3];
pub const TAKES_NEEDED: usize = 2;
