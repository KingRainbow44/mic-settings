//! The window. It sets up the sound and never carries it, so closing it changes nothing.

mod bypass;
mod closed_picker;
mod demo;
#[cfg(windows)]
mod desktop_process;
mod dial_row;
mod eq_table;
mod gpu;
mod levels;
mod microphone_picker;
mod model;
mod notice;
mod number_field;
mod only_window;
mod page;
mod profile_picker;
pub mod recorder;
mod remove;
mod reveal;
mod save_profile;
mod scratch_folder;
mod section;
mod setup;
mod slider_row;
mod status_line;
mod switch_row;
#[cfg(test)]
mod test_page;
mod test_recording;
mod theme;
mod tokens;
mod tone;
mod view_model;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Context as _;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use tracing::{Level, error};

use crate::ui::demo::{DemoGpu, DemoHost, DemoListener, DemoSetup};
use crate::ui::model::{
    Files, GpuTools, Listener, Model, SetupTools, System, SystemGpu, SystemListener, SystemSetup,
};
use crate::ui::only_window::OnlyWindow;
use crate::ui::page::{Page, WINDOW_TITLE};
use crate::ui::scratch_folder::ScratchFolder;
use crate::ui::tokens::{SCREEN_MARGIN, WINDOW_HEIGHT, WINDOW_MIN_HEIGHT, WINDOW_WIDTH};
use crate::ui::view_model::{MicrophoneSource, ViewModel};

/// The browser default, which the sizes are measured in before there is a window.
const REM: Pixels = px(16.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    ThisPc,
    /// A made-up sound and made-up microphones, all in a temporary folder.
    Demo,
}

impl Source {
    /// The demo has a state file of its own, so it may run beside the real window.
    fn window_name(self) -> &'static str {
        match self {
            Self::ThisPc => "mic-settings-window",
            Self::Demo => "mic-settings-demo-window",
        }
    }
}

/// Returns when the window is closed, or at once when one is open already.
pub fn run(source: Source) -> anyhow::Result<()> {
    prepare_process();
    let (wake, wakes) = async_channel::bounded(1);
    let only_window = OnlyWindow::claim(source.window_name(), move || {
        // A full channel already brings the window to the front.
        let _ = wake.try_send(());
    })?;
    let Some(_only_window) = only_window else {
        return Ok(());
    };

    match source {
        Source::ThisPc => {
            let files = Files::of_this_user()?;
            let setup = SystemSetup {
                program: files.program.clone(),
                state_file: files.state.clone(),
            };
            let gpu = SystemGpu::new(files.program.clone(), files.state.clone());
            let pc = Pc {
                files,
                microphones: MicrophoneSource::System,
                listener: Box::new(SystemListener),
                setup: Arc::new(setup),
                gpu: Arc::new(gpu),
            };
            open(pc, wakes)
        }
        Source::Demo => {
            let folder = ScratchFolder::new().context("could not make a folder for the demo")?;
            let files = Files::in_folder(folder.path());
            let _host = DemoHost::start(&files.state)?;
            let pc = Pc {
                files,
                microphones: MicrophoneSource::Fixed(demo::microphones()),
                listener: Box::new(DemoListener),
                setup: Arc::new(DemoSetup::new(System::HERE)),
                gpu: Arc::new(DemoGpu),
            };
            open(pc, wakes)
        }
    }
}

/// What the window shows and changes: the real one, or one that we made up.
struct Pc {
    files: Files,
    microphones: MicrophoneSource,
    listener: Box<dyn Listener>,
    setup: Arc<dyn SetupTools>,
    gpu: Arc<dyn GpuTools>,
}

fn prepare_process() {
    tracing_subscriber::fmt()
        .with_max_level(Level::WARN)
        .with_writer(std::io::stderr)
        .init();
    #[cfg(windows)]
    crate::own_console::close();
}

fn open(pc: Pc, wakes: async_channel::Receiver<()>) -> anyhow::Result<()> {
    show(WINDOW_TITLE, window_options, wakes, |window, cx| {
        page(pc, System::HERE, window, cx)
    })
}

/// Runs the app with one window, until that one is closed. Every wake brings it to the front.
fn show<V: Render>(
    title: &'static str,
    options: impl FnOnce(&App) -> WindowOptions + 'static,
    wakes: async_channel::Receiver<()>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> anyhow::Result<()> {
    let failure = Rc::new(RefCell::new(None));
    let failure_in_app = failure.clone();
    application().with_assets(assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        if let Err(error) = theme::install(cx) {
            *failure_in_app.borrow_mut() = Some(error);
            cx.quit();
            return;
        }

        let window = open_window(options(cx), cx, move |window, cx| {
            theme::follow_system(window, cx);
            theme::read_system_again(cx);
            window.set_window_title(title);
            build(window, cx)
        });
        cx.spawn(async move |cx| {
            let (window, _page) = match window.await {
                Ok(opened) => opened,
                Err(error) => {
                    *failure_in_app.borrow_mut() = Some(error);
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            while wakes.recv().await.is_ok() {
                let woken = window.update(cx, |_, window, _| window.activate_window());
                if let Err(error) = woken {
                    error!("could not bring the window to the front: {error:#}");
                }
            }
        })
        .detach();
        cx.activate(true);
    });

    match failure.take() {
        Some(error) => Err(error).context("could not open the window"),
        None => Ok(()),
    }
}

fn page(pc: Pc, system: System, window: &mut Window, cx: &mut App) -> Entity<Page> {
    let now = cx.background_executor().now();
    let model = Model::open(system, pc.files, pc.listener, pc.setup, pc.gpu, now);
    let view_model = cx.new(|cx| ViewModel::new(model, pc.microphones, window, cx));

    cx.new(|cx| Page::new(view_model, window, cx))
}

fn window_options(cx: &App) -> WindowOptions {
    let screen_height = cx
        .primary_display()
        .map(|display| display.visible_bounds().size.height);
    let wanted = WINDOW_HEIGHT.to_pixels(REM);
    let height = screen_height.map_or(wanted, |screen_height| {
        wanted.min(screen_height - SCREEN_MARGIN.to_pixels(REM))
    });
    let width = WINDOW_WIDTH.to_pixels(REM);

    WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(width, height), cx)),
        window_min_size: Some(size(width, WINDOW_MIN_HEIGHT.to_pixels(REM))),
        app_id: Some(WINDOW_TITLE.to_owned()),
        ..TitleBar::window_options()
    }
}
