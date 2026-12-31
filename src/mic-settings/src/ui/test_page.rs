use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Background, Bounds, Context, Role, TestAppContext,
    VisualTestContext, WeakEntity, Window, WindowBounds, WindowOptions, point, px, size,
};
use mic_settings_devices::CaptureDevice;
use mic_settings_dsp::ChainParams;
use mic_settings_state::{Profile, StateWriter};

use crate::ui::model::{FakeGpu, FakeListener, FakeSetup, Files, SetupReading, System};
use crate::ui::page::Page;
use crate::ui::scratch_folder::ScratchFolder;
use crate::ui::tokens::METER_FRAME;
use crate::ui::view_model::{MicrophoneSource, ViewModel};
use crate::ui::{Pc, demo, page, theme};

/// A window that is never shown. A test uses it with the keyboard and reads it as a reader does.
pub struct TestWindow {
    pub window: AnyWindowHandle,
}

/// The whole page in such a window, over a state file of its own.
pub struct TestPage {
    pub files: Files,
    /// The window owns the page, and a test may close it.
    page: WeakEntity<Page>,
    test_window: TestWindow,
    /// What the test section listens to.
    pub streams: FakeListener,
    pub setup: FakeSetup,
    pub gpu: FakeGpu,
    _folder: ScratchFolder,
}

/// What a page finds when it opens.
pub struct Given {
    pub system: System,
    pub state_file: StateFile,
    /// What a good state file holds.
    pub params: ChainParams,
    /// The user's own profiles.
    pub profiles: Vec<(&'static str, ChainParams)>,
    pub microphones: Vec<CaptureDevice>,
    /// What the first look at the setup finds. Without one the state file decides.
    pub setup: SetupReading,
}

pub enum StateFile {
    Good,
    Missing,
    Damaged,
}

impl Default for Given {
    fn default() -> Self {
        Self {
            system: System::Windows,
            state_file: StateFile::Good,
            params: ChainParams::default(),
            profiles: Vec::new(),
            microphones: demo::microphones(),
            setup: SetupReading::default(),
        }
    }
}

impl TestPage {
    pub async fn open(given: Given, cx: &mut TestAppContext) -> Self {
        let folder = ScratchFolder::new().unwrap();
        let files = Files::in_folder(folder.path());
        match given.state_file {
            StateFile::Good => {
                StateWriter::create(&files.state, &given.params).unwrap();
            }
            StateFile::Damaged => std::fs::write(&files.state, b"not a block").unwrap(),
            StateFile::Missing => {}
        }

        for (name, params) in &given.profiles {
            let file = files.profiles.join(format!("{name}.toml"));
            Profile::new(params).unwrap().save(&file).unwrap();
        }

        let streams = FakeListener::default();
        let setup = FakeSetup::new(given.setup);
        let gpu = FakeGpu::default();
        let pc = Pc {
            files: files.clone(),
            microphones: MicrophoneSource::Fixed(given.microphones),
            listener: Box::new(streams.clone()),
            setup: Arc::new(setup.clone()),
            gpu: Arc::new(gpu.clone()),
        };
        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(cx).unwrap();
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(480.0), px(864.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                page(pc, given.system, window, cx)
            })
        });
        let (window, page) = opened.await.unwrap();
        // Only an active window tells its fields that the focus came or went.
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();

        Self {
            files,
            page: page.downgrade(),
            test_window: TestWindow { window },
            streams,
            setup,
            gpu,
            _folder: folder,
        }
    }

    pub fn change_model(
        &self,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut ViewModel, &mut Context<ViewModel>),
    ) {
        let page = self.page.upgrade().unwrap();
        cx.update(|cx| {
            let view_model = page.read(cx).view_model().clone();
            view_model.update(cx, change);
        });
        cx.run_until_parked();
    }

    pub fn params_in_block(&self) -> ChainParams {
        let writer = StateWriter::open(&self.files.state).unwrap();
        writer.read_params().unwrap()
    }
}

impl Deref for TestPage {
    type Target = TestWindow;

    fn deref(&self) -> &TestWindow {
        &self.test_window
    }
}

impl TestWindow {
    pub fn with_window<R>(
        &self,
        cx: &mut TestAppContext,
        act: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let window = self.window;
        let result = cx.update_window(window, |_, window, cx| act(window, cx));
        cx.run_until_parked();

        result.unwrap()
    }

    /// Presses keys one after the other, with a frame after each.
    pub fn press(&self, keys: &str, cx: &mut TestAppContext) {
        for key in keys.split_whitespace() {
            self.with_window(cx, |window, cx| window.press(key, cx));
        }
    }

    /// Types into the field that has the focus.
    pub fn type_text(&self, text: &str, cx: &mut TestAppContext) {
        self.with_window(cx, |window, cx| window.input(text, cx));
    }

    /// Goes to a control as a keyboard user does.
    pub fn tab_to(&self, label: &str, cx: &mut TestAppContext) {
        const MORE_THAN_ALL_CONTROLS: usize = 60;

        for _ in 0..MORE_THAN_ALL_CONTROLS {
            self.press("tab", cx);
            if self.focused(cx).unwrap().label() == Some(label) {
                return;
            }
        }
        panic!("Tab never reaches {label}");
    }

    /// The control that has the focus.
    pub fn focused(&self, cx: &mut TestAppContext) -> Option<ElementSnapshot> {
        self.with_window(cx, |window, cx| {
            window.render_frame(cx);
            // A dialog and a frame count as focused with what is inside them.
            window
                .elements()
                .into_iter()
                .filter(|element| element.focused() == Some(true))
                .max_by_key(|element| element.path().len())
        })
    }

    pub fn find(&self, label: &str, cx: &mut TestAppContext) -> Option<ElementSnapshot> {
        self.with_window(cx, |window, cx| {
            window.render_frame(cx);
            window.try_find_by_label(label)
        })
    }

    /// For a name that two elements share, such as a number field and the text in it.
    pub fn find_as(
        &self,
        role: Role,
        label: &str,
        cx: &mut TestAppContext,
    ) -> Option<ElementSnapshot> {
        self.with_window(cx, |window, cx| {
            window.render_frame(cx);
            let elements = window.find_all_by_role(role);
            elements
                .into_iter()
                .find(|element| element.label() == Some(label))
        })
    }

    /// Brings another window to the front.
    pub fn deactivate(&self, cx: &mut TestAppContext) {
        VisualTestContext::from_window(self.window, cx).deactivate_window();
    }

    /// Is a button with this name painted in the color of a primary one?
    pub fn is_primary(&self, label: &str, cx: &mut TestAppContext) -> bool {
        self.with_window(cx, |window, cx| {
            window.render_frame(cx);
            let fill = Background::from(cx.theme().tokens.button_primary);
            let scale = window.scale_factor();
            let quads = window.painted_quads();

            window.find_all_by_role(Role::Button).iter().any(|button| {
                let place = button.bounds().scale(scale);
                let is_filled = quads
                    .iter()
                    .any(|quad| quad.background == fill && quad.bounds == place);

                button.label() == Some(label) && is_filled
            })
        })
    }

    pub fn labels_of(&self, role: Role, cx: &mut TestAppContext) -> Vec<String> {
        self.with_window(cx, |window, cx| {
            window.render_frame(cx);
            let elements = window.find_all_by_role(role);
            elements
                .iter()
                .filter_map(|element| element.label().map(str::to_owned))
                .collect()
        })
    }

    /// What a reader hears from a live region.
    pub fn spoken(&self, region: &str, cx: &mut TestAppContext) -> Option<String> {
        let tree = self.tree(cx);
        let (_, node) = tree.split_once(&format!(r#"Name(\"{region}\")"#))?;
        let (node, _) = node.split_once("accesskit_id").unwrap_or((node, ""));
        let (_, label) = node.split_once(r#""label": ""#)?;
        let (label, _) = label.split_once('"')?;

        Some(label.to_owned())
    }

    /// Tells one node of a reader from another. A new one is announced again.
    pub fn node_of(&self, region: &str, cx: &mut TestAppContext) -> String {
        let tree = self.tree(cx);
        let name = format!(r#"Name(\"{region}\")"#);
        let (before, _) = tree.split_once(&name).unwrap();
        let id = before.lines().rfind(|line| line.contains("accesskit_id"));

        id.unwrap().trim().to_owned()
    }

    /// Does a reader find this text anywhere?
    pub fn reads(&self, text: &str, cx: &mut TestAppContext) -> bool {
        self.tree(cx).contains(text)
    }

    fn tree(&self, cx: &mut TestAppContext) -> String {
        let mut visual = VisualTestContext::from_window(self.window, cx);
        visual.simulate_accessibility_activation();
        self.with_window(cx, |window, cx| {
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().unwrap()
        })
    }

    /// Lets time pass in the steps of the look at the host.
    pub fn wait(&self, time: Duration, cx: &mut TestAppContext) {
        let steps = time.as_millis().div_ceil(METER_FRAME.as_millis());
        for _ in 0..steps {
            cx.executor().advance_clock(METER_FRAME);
            cx.run_until_parked();
        }
    }
}
