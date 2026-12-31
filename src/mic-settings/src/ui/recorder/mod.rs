//! The second window, which records samples for the training.

#[cfg(test)]
mod fake_microphones;
mod labels;
mod level;
mod model;
#[cfg(windows)]
mod on_top;
mod page;
#[cfg(test)]
mod tests;
mod words;

use std::path::{PathBuf, absolute};
use std::sync::Arc;

use anyhow::Context as _;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use jiff::ZonedDateTime;

use crate::record::microphone::SystemMicrophones;
use crate::ui::model::System;
use crate::ui::only_window::OnlyWindow;
use crate::ui::recorder::model::{Recorder, Setup};
use crate::ui::recorder::page::{RecorderPage, WINDOW_TITLE, Watching};
use crate::ui::tokens::{RECORDER_CORNER, RECORDER_HEIGHT, RECORDER_MIN_HEIGHT, RECORDER_WIDTH};
use crate::ui::{REM, prepare_process, show};

const WINDOW_NAME: &str = "mic-settings-recorder-window";

/// Returns when the window is closed, or at once when one is open already.
pub fn run(name_part: Option<String>, out: PathBuf, allow_effects: bool) -> anyhow::Result<()> {
    let out = absolute(&out).with_context(|| format!("{} is no folder", out.display()))?;
    prepare_process();
    let (wake, wakes) = async_channel::bounded(1);
    let only_window = OnlyWindow::claim(WINDOW_NAME, move || {
        // A full channel already brings the window to the front.
        let _ = wake.try_send(());
    })?;
    let Some(_only_window) = only_window else {
        return Ok(());
    };

    let setup = Setup {
        name_part,
        allow_effects,
        out,
        microphones: Arc::new(SystemMicrophones::default()),
        wall_clock: Box::new(ZonedDateTime::now),
    };
    show(WINDOW_TITLE, window_options, wakes, |window, cx| {
        #[cfg(windows)]
        if let Err(error) = on_top::keep_on_top(WINDOW_TITLE) {
            tracing::warn!("the recorder can be covered by other windows: {error:#}");
        }
        let recorder = Recorder::new(setup, cx.background_executor().now());
        cx.new(|cx| RecorderPage::new(recorder, System::HERE, Watching::TheSystem, window, cx))
    })
}

fn window_options(cx: &App) -> WindowOptions {
    let screen = cx.primary_display().map(|display| display.visible_bounds());
    let bounds = match screen {
        Some(screen) => bounds_in_corner(screen),
        None => Bounds::new(Point::default(), full_size()),
    };

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(bounds.size.width, RECORDER_MIN_HEIGHT.to_pixels(REM))),
        app_id: Some(WINDOW_TITLE.to_owned()),
        ..TitleBar::window_options()
    }
}

fn full_size() -> Size<Pixels> {
    size(
        RECORDER_WIDTH.to_pixels(REM),
        RECORDER_HEIGHT.to_pixels(REM),
    )
}

/// Lower right, and small where the full window doesn't fit.
fn bounds_in_corner(screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let corner = RECORDER_CORNER.to_pixels(REM);
    let mut size = full_size();
    if size.height + corner * 2.0 > screen.size.height {
        size.height = RECORDER_MIN_HEIGHT.to_pixels(REM);
    }
    let origin = point(
        screen.right() - corner - size.width,
        screen.bottom() - corner - size.height,
    );

    Bounds::new(origin, size)
}
