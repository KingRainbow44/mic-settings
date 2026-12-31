use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, TitleBar, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::bypass::Bypass;
use crate::ui::gpu::GpuSwitch;
use crate::ui::levels::Levels;
use crate::ui::microphone_picker::MicrophonePicker;
use crate::ui::model::{Controls, Mark, StepKind};
use crate::ui::remove::Remove;
use crate::ui::reveal::FollowFocus;
use crate::ui::setup::Setup;
use crate::ui::status_line::StatusLine;
use crate::ui::test_recording::TestRecording;
use crate::ui::theme;
use crate::ui::tokens::{COLUMN_WIDTH, COMPACT_BELOW, GAP_ROW, LINE, PAGE_INSET};
use crate::ui::tone::Tone;
use crate::ui::view_model::ViewModel;

pub const WINDOW_TITLE: &str = "mic-settings";

/// On a low window the head scrolls with the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Regular,
    Compact,
}

impl Layout {
    pub fn of(window: &Window) -> Self {
        if window.viewport_size().height < COMPACT_BELOW.to_pixels(window.rem_size()) {
            Self::Compact
        } else {
            Self::Regular
        }
    }
}

/// The one page of the window.
pub struct Page {
    view_model: Entity<ViewModel>,
    microphone: Entity<MicrophonePicker>,
    status: Entity<StatusLine>,
    bypass: Entity<Bypass>,
    remove: Entity<Remove>,
    tone: Entity<Tone>,
    test: Entity<TestRecording>,
    gpu: Entity<GpuSwitch>,
    setup: Entity<Setup>,
    levels: Entity<Levels>,
    scroll: ScrollHandle,
    follow_focus: FollowFocus,
    /// Did this PC say that nothing is installed?
    is_first_use: bool,
    /// Goes to Bypass once the controls are open again.
    wants_bypass: bool,
    /// Goes to Install once Windows lists the microphone again after an uninstall.
    wants_install: bool,
    _subscriptions: [Subscription; 3],
}

impl Page {
    pub fn new(view_model: Entity<ViewModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe_in(&view_model, window, |this, _, window, cx| {
                this.keep_focus(window, cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    theme::read_system_again(cx);
                }
                cx.notify();
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                // Kit's root takes Tab after a blur, and a dialog looks after its own focus.
                if window.focused(cx).is_some() && !window.has_active_dialog(cx) {
                    this.wants_bypass = true;
                    this.keep_focus(window, cx);
                }
            }),
        ];

        let scroll = ScrollHandle::new();

        Self {
            microphone: cx.new(|cx| MicrophonePicker::new(view_model.clone(), window, cx)),
            status: cx.new(|cx| StatusLine::new(view_model.clone(), cx)),
            bypass: cx.new(|cx| Bypass::new(view_model.clone(), cx)),
            remove: cx.new(|cx| Remove::new(view_model.clone(), window, cx)),
            tone: cx.new(|cx| Tone::new(view_model.clone(), &scroll, window, cx)),
            test: cx.new(|cx| TestRecording::new(view_model.clone(), &scroll, cx)),
            gpu: cx.new(|cx| GpuSwitch::new(view_model.clone(), &scroll, cx)),
            levels: cx.new(|cx| Levels::new(view_model.clone(), cx)),
            setup: cx.new(|cx| Setup::new(view_model.clone(), &scroll, window, cx)),
            view_model,
            follow_focus: FollowFocus::new(scroll.clone()),
            scroll,
            is_first_use: false,
            wants_bypass: false,
            wants_install: false,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn view_model(&self) -> &Entity<ViewModel> {
        &self.view_model
    }

    /// Moves the focus on when the button that has it goes away.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_install(window, cx);
        let model = self.view_model.read(cx).model();
        // Every control is closed during a step, and the button may come back after it.
        if model.controls() == Controls::Waiting {
            return;
        }

        let lost_focus = self.status.read(cx).lost_focus(window, cx);
        if self.wants_bypass || lost_focus {
            self.wants_bypass = false;
            self.focus_first_control(window, cx);
            if Layout::of(window) == Layout::Compact {
                self.scroll.set_offset(Point::default());
            }
        }
    }

    /// Nothing installed leads to Install, and an install that worked away from it.
    fn follow_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.view_model.read(cx).model();
        let is_first_use = model.is_known() && model.controls() == Controls::NotDrawn;
        if is_first_use == self.is_first_use {
            self.follow_late_microphone(window, cx);
            return;
        }

        self.is_first_use = is_first_use;
        let failed = model
            .setup_shown()
            .notice
            .is_some_and(|notice| notice.mark == Mark::Failed);
        let setup = self.setup.clone();
        let had_focus = setup.read(cx).has_focus(window, cx);
        if is_first_use {
            if had_focus || window.focused(cx).is_none() {
                setup.update(cx, |setup, cx| {
                    setup.focus_button(StepKind::Install, window, cx);
                });
            }
            self.wants_install = had_focus;
        } else if had_focus && failed {
            setup.update(cx, |setup, cx| {
                setup.focus_button(StepKind::Uninstall, window, cx);
            });
        } else {
            self.wants_bypass = had_focus;
        }
    }

    /// Install is closed until the microphone is there, so the focus waits on the picker.
    fn follow_late_microphone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = self.setup.read(cx).is_open(StepKind::Install, cx);
        if !self.wants_install || !is_open {
            return;
        }

        self.wants_install = false;
        // Whoever went on meanwhile stays where they are.
        if self.microphone.read(cx).is_closed_and_focused(window) {
            let setup = self.setup.clone();
            setup.update(cx, |setup, cx| {
                setup.focus_button(StepKind::Install, window, cx);
            });
        }
    }

    fn focus_first_control(&self, window: &mut Window, cx: &mut Context<Self>) {
        let controls = self.view_model.read(cx).model().controls();
        let install = StepKind::Install;
        if controls == Controls::Enabled {
            self.bypass.focus_handle(cx).focus(window, cx);
        } else if controls == Controls::NotDrawn && self.setup.read(cx).is_open(install, cx) {
            let setup = self.setup.clone();
            setup.update(cx, |setup, cx| setup.focus_button(install, window, cx));
        } else {
            let microphone = self.microphone.clone();
            microphone.update(cx, |microphone, cx| microphone.focus(window, cx));
        }
    }

    fn head(&self, controls: Controls) -> Div {
        column()
            .pt(GAP_ROW)
            .child(self.microphone.clone())
            .child(self.status.clone())
            .when(controls != Controls::NotDrawn, |this| {
                this.child(self.bypass.clone())
            })
    }

    fn sections(&self, controls: Controls) -> impl IntoElement + use<> {
        column()
            .when(controls != Controls::NotDrawn, |this| {
                this.child(self.remove.clone())
                    .child(self.tone.clone())
                    .child(self.test.clone())
                    .child(self.gpu.clone())
            })
            .child(self.setup.clone())
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = Layout::of(window);
        let controls = self.view_model.read(cx).model().controls();
        let head = self.head(controls);
        let theme = cx.theme();
        let (fixed_head, scrolling_head) = match layout {
            // Without Remove the next section brings its own line.
            Layout::Regular if controls == Controls::NotDrawn => (Some(head), None),
            Layout::Regular => {
                let head = head.border_b_1().border_color(theme.border);
                (Some(head), None)
            }
            Layout::Compact => (None, Some(head)),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_sm()
            .line_height(relative(LINE))
            // Not in the head, whose place changes with the height. A reader would hear it again.
            .child(
                LiveRegion::new("status-spoken", self.status.read(cx).spoken())
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(title_bar(window, cx))
            .children(fixed_head)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("page")
                            .test_support()
                            .flex()
                            .flex_col()
                            .size_full()
                            .track_scroll(&self.scroll)
                            .overflow_y_scroll()
                            .child(self.follow_focus.first())
                            .children(scrolling_head)
                            .child(self.sections(controls))
                            .child(self.follow_focus.last()),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .when(controls != Controls::NotDrawn, |this| {
                this.child(column().child(self.levels.clone()))
            })
    }
}

/// The text column, in the middle of a wider window.
fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .mx_auto()
        .w(COLUMN_WIDTH)
}

fn title_bar(window: &Window, cx: &App) -> impl IntoElement + use<> {
    let color = if window.is_window_active() {
        cx.theme().foreground
    } else {
        cx.theme().muted_foreground
    };

    TitleBar::new().pl(PAGE_INSET).child(
        div()
            .text_xs()
            .text_color(color)
            .child(Text::new_inaccessible(WINDOW_TITLE.into())),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Pixels, Role, ScrollDelta, TestAppContext, WindowVisibility, point, px, size};
    use mic_settings_devices::DeviceId;
    use mic_settings_dsp::{Chain, ChainParams, FRAME_SAMPLES, NullRemover};
    use mic_settings_state::{Engine, MicrophoneId, Settings};

    use crate::ui::demo;
    use crate::ui::model::System;
    use crate::ui::test_page::{Given, StateFile, TestPage};
    use crate::ui::tokens::{METER_FRAME, SAVE_AFTER, STATUS_SETTLE};

    #[gpui_kit::test]
    async fn tab_walks_the_controls_in_reading_order(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        assert!(page.focused(cx).is_none(), "the window opened with a focus");

        let walked = walk(&page, cx);

        let expected = [
            (Role::ComboBox, "Microphone"),
            (Role::Switch, "Bypass"),
            (Role::Switch, "Remove keyboard"),
            (Role::Switch, "Remove mouse"),
            (Role::Switch, "Remove hiss and fans"),
            (Role::Slider, "Strength in percent"),
            (Role::ComboBox, "Profile"),
            (Role::Button, "Save as, profile"),
            (Role::Switch, "High-pass"),
            (Role::Slider, "High-pass frequency in hertz"),
            (Role::Switch, "EQ"),
            (Role::Switch, "Compressor"),
            (Role::Slider, "Limiter ceiling in decibels"),
            (Role::Slider, "Output level in decibels"),
            (Role::Button, "Record 10 s"),
            (Role::Switch, "Live monitor"),
            (Role::Switch, "Use the GPU"),
            (Role::Button, "Repair"),
            (Role::Button, "Uninstall"),
            (Role::Button, "Copy uninstall command"),
        ];
        assert_eq!(walked, expected.map(|(role, name)| (role, name.to_owned())));
    }

    #[gpui_kit::test]
    async fn with_every_stage_on_tab_walks_the_list_of_the_design(cx: &mut TestAppContext) {
        const DESIGN: &str = include_str!("../../../../docs/design/accessibility.md");
        let params = ChainParams {
            eq_enabled: true,
            compressor_enabled: true,
            ..Default::default()
        };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;

        let walked = walk(&page, cx);

        // In a number field the focus is on the text inside the spin button.
        let expected = [
            (Role::ComboBox, "Microphone", "Microphone"),
            (Role::Switch, "Bypass", "Bypass"),
            (Role::Switch, "Remove keyboard", "Keyboard"),
            (Role::Switch, "Remove mouse", "Mouse"),
            (Role::Switch, "Remove hiss and fans", "Hiss and fans"),
            (Role::Slider, "Strength in percent", "Strength"),
            (Role::ComboBox, "Profile", "Profile"),
            (Role::Button, "Save as, profile", "Save as"),
            (Role::Switch, "High-pass", "High-pass"),
            (Role::Slider, "High-pass frequency in hertz", "[Frequency]"),
            (Role::Switch, "EQ", "EQ"),
            (
                Role::TextInput,
                "Low shelf, frequency in hertz",
                "[Low shelf: frequency",
            ),
            (Role::TextInput, "Low shelf, gain in decibels", "gain"),
            (Role::TextInput, "Low shelf, Q", "Q"),
            (Role::TextInput, "Peak 1, frequency in hertz", "Peak 1"),
            (Role::TextInput, "Peak 1, gain in decibels", ""),
            (Role::TextInput, "Peak 1, Q", ""),
            (Role::TextInput, "Peak 2, frequency in hertz", "Peak 2"),
            (Role::TextInput, "Peak 2, gain in decibels", ""),
            (Role::TextInput, "Peak 2, Q", ""),
            (
                Role::TextInput,
                "High shelf, frequency in hertz",
                "High shelf",
            ),
            (Role::TextInput, "High shelf, gain in decibels", ""),
            (Role::TextInput, "High shelf, Q", ""),
            (Role::Switch, "Compressor", "Compressor"),
            (Role::Slider, "Threshold in decibels", "[Threshold"),
            (Role::Slider, "Ratio to one", "Ratio"),
            (Role::Slider, "Attack in milliseconds", "Attack"),
            (Role::Slider, "Release in milliseconds", "Release"),
            (Role::Slider, "Makeup in decibels", "Makeup"),
            (
                Role::Slider,
                "Limiter ceiling in decibels",
                "Limiter ceiling",
            ),
            (Role::Slider, "Output level in decibels", "Output level"),
            (Role::Button, "Record 10 s", "Record 10 s"),
            (Role::Switch, "Live monitor", "Live monitor"),
            (Role::Switch, "Use the GPU", "Use the GPU"),
            (Role::Button, "Repair", "Repair"),
            (Role::Button, "Uninstall", "Uninstall"),
            (Role::Button, "Copy uninstall command", "Copy command"),
        ];
        assert_eq!(
            walked,
            expected.map(|(role, name, _)| (role, name.to_owned()))
        );
        let (_, mut rest) = DESIGN.split_once("## Focus order").unwrap();
        for (_, _, words) in expected {
            let found = rest.split_once(words);
            (_, rest) = found.unwrap_or_else(|| panic!("{words} comes earlier in the design"));
        }
    }

    #[gpui_kit::test]
    async fn shift_tab_leads_from_the_first_control_to_the_last(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        page.press("tab shift-tab", cx);
        let last = Some("Copy uninstall command");
        assert_eq!(page.focused(cx).unwrap().label(), last);
        page.press("shift-tab shift-tab shift-tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Use the GPU"));
    }

    /// Every stop of Tab until it is back at the first one.
    fn walk(page: &TestPage, cx: &mut TestAppContext) -> Vec<(Role, String)> {
        let mut walked = Vec::new();
        loop {
            page.press("tab", cx);
            let control = page.focused(cx).unwrap();
            let stop = (control.role().unwrap(), control.label().unwrap().to_owned());
            if walked.first() == Some(&stop) {
                return walked;
            }
            walked.push(stop);
        }
    }

    #[gpui_kit::test]
    async fn every_stop_of_tab_scrolls_into_view_with_room_around_it(cx: &mut TestAppContext) {
        const GAP: Pixels = px(8.0);

        for height in [864.0, 704.0, 480.0] {
            let params = ChainParams {
                eq_enabled: true,
                compressor_enabled: true,
                ..Default::default()
            };
            let page = TestPage::open(Given { params, ..Default::default() }, cx).await;
            cx.simulate_window_resize(page.window, size(px(480.0), px(height)));
            cx.run_until_parked();

            let stops = walk(&page, cx).len();
            for key in ["tab", "shift-tab"] {
                for _ in 0..stops {
                    let control = page.focused(cx).unwrap();
                    let scrolled = page.with_window(cx, |window, _| window.find("page"));
                    if control.path().starts_with(scrolled.path()) {
                        let (control_at, view) = (control.bounds(), scrolled.bounds());
                        let has_room = control_at.top() - GAP >= view.top()
                            && control_at.bottom() + GAP <= view.bottom();
                        assert!(
                            has_room,
                            "{:?} is at {control_at:?} in {view:?} after {key} at {height}",
                            control.label()
                        );
                    }
                    page.press(key, cx);
                }
            }
        }
    }

    #[gpui_kit::test]
    async fn the_page_stays_where_it_is_for_the_mouse_and_for_the_fixed_head(
        cx: &mut TestAppContext,
    ) {
        let page = TestPage::open(Given::default(), cx).await;
        let remove_top = |cx: &mut TestAppContext| {
            let remove = page.find_as(Role::Group, "Remove", cx).unwrap();
            remove.bounds().top()
        };
        page.tab_to("Copy uninstall command", cx);
        let scrolled_to = remove_top(cx);

        page.press("tab tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Bypass"));
        assert_eq!(remove_top(cx), scrolled_to);

        let view = page.with_window(cx, |window, _| window.find("page").bounds());
        let half_hidden = page.find("Live monitor", cx).unwrap().bounds();
        let scroll_by = view.bottom() - half_hidden.center().y;
        page.with_window(cx, |window, cx| {
            let delta = ScrollDelta::Pixels(point(px(0.0), scroll_by));
            window.scroll("page", delta, cx);
        });
        let scrolled_to = remove_top(cx);
        page.with_window(cx, |window, cx| {
            window.click_at("live-monitor", point(px(20.0), px(4.0)), cx);
        });
        assert_eq!(page.focused(cx).unwrap().label(), Some("Live monitor"));
        assert_eq!(remove_top(cx), scrolled_to);
    }

    #[gpui_kit::test]
    async fn the_line_above_remove_stays_only_under_a_fixed_head(cx: &mut TestAppContext) {
        const LINE: Pixels = px(1.0);
        const SECTION_TOP: Pixels = px(12.0);

        for (height, head_is_fixed) in [(864.0, true), (480.0, false)] {
            let page = TestPage::open(Given::default(), cx).await;
            cx.simulate_window_resize(page.window, size(px(480.0), px(height)));
            cx.run_until_parked();

            let remove = page.find_as(Role::Group, "Remove", cx).unwrap().bounds();
            let heading = page.find_as(Role::Heading, "Remove", cx).unwrap().bounds();
            let own_line = if head_is_fixed { px(0.0) } else { LINE };
            assert_eq!(heading.top() - remove.top(), SECTION_TOP + own_line);

            page.tab_to("Use the GPU", cx);
            let bypass = page.find("Bypass", cx).unwrap().bounds();
            let view = page.with_window(cx, |window, _| window.find("page").bounds());
            assert_eq!(bypass.bottom() + LINE == view.top(), head_is_fixed);
        }
    }

    #[gpui_kit::test]
    async fn a_lower_window_does_not_announce_an_old_status_again(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.change_model(cx, |view_model, cx| {
            view_model.list_microphones(Vec::new(), cx);
        });
        page.wait(STATUS_SETTLE + METER_FRAME, cx);
        let spoken = page.spoken("status-spoken", cx).unwrap();
        assert!(spoken.starts_with("Microphone unplugged"), "{spoken}");
        let node = page.node_of("status-spoken", cx);

        cx.simulate_window_resize(page.window, size(px(480.0), px(600.0)));
        cx.run_until_parked();

        assert_eq!(page.node_of("status-spoken", cx), node);
        assert_eq!(page.spoken("status-spoken", cx), Some(spoken));
    }

    #[gpui_kit::test]
    async fn every_section_is_a_group_with_a_heading(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        // From top to bottom of the window, where the levels lie over what is scrolled out.
        let sections = ["Remove", "Tone", "Levels", "Test", "GPU", "Setup"];
        assert_eq!(page.labels_of(Role::Group, cx), sections);
        assert_eq!(page.labels_of(Role::Heading, cx), sections);
    }

    #[gpui_kit::test]
    async fn a_switch_tells_its_state_and_its_help(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        for (name, is_on, help) in [
            (
                "Bypass",
                false,
                "Apps get the plain microphone while this is on.",
            ),
            ("Remove keyboard", true, "Key presses"),
            ("Remove mouse", true, "Clicks and the scroll wheel"),
            (
                "Remove hiss and fans",
                false,
                "Steady noise in the background",
            ),
        ] {
            let switch = page.find(name, cx).unwrap();
            assert_eq!(switch.checked(), Some(is_on), "{name}");
            assert_eq!(switch.description(), Some(help));
        }
    }

    #[gpui_kit::test]
    async fn space_and_enter_turn_a_switch_in_the_block(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        page.press("tab tab space", cx);
        assert!(page.params_in_block().bypass);
        page.press("enter", cx);
        assert!(!page.params_in_block().bypass);

        page.press("tab tab space tab enter", cx);
        let params = page.params_in_block();
        assert!(params.remove_keyboard);
        assert!(!params.remove_mouse);
        assert!(params.remove_hiss);
    }

    #[gpui_kit::test]
    async fn the_strength_follows_the_keys_and_stays_in_its_range(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.press("tab tab tab tab tab tab", cx);

        for (keys, strength) in [
            ("right", 1.0),
            ("left", 0.99),
            ("down pagedown", 0.88),
            ("home", 0.0),
            ("left", 0.0),
            ("up pageup", 0.11),
            ("end", 1.0),
        ] {
            page.press(keys, cx);
            assert_eq!(page.params_in_block().strength, strength, "after {keys}");
        }
    }

    #[gpui_kit::test]
    async fn a_press_with_the_mouse_anywhere_in_the_row_turns_the_switch(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        page.with_window(cx, |window, cx| window.click("bypass", cx));

        assert!(page.params_in_block().bypass);
    }

    #[gpui_kit::test]
    async fn a_microphone_is_picked_by_keyboard_and_remembered(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        page.press("tab enter down enter", cx);

        let picker = page.find("Microphone", cx).unwrap();
        assert_eq!(picker.value(), Some("Headset (Demo)"));
        page.wait(SAVE_AFTER, cx);
        let settings = Settings::load(&page.files.settings).unwrap();
        let picked = MicrophoneId("Headset (Demo)".to_owned());
        assert_eq!(settings.microphone_id, Some(picked));
    }

    #[gpui_kit::test]
    async fn escape_closes_the_list_without_a_change(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        page.press("tab enter down escape", cx);

        let picker = page.find("Microphone", cx).unwrap();
        assert_eq!(picker.value(), Some("Microphone (Demo K669)"));
        assert_eq!(page.focused(cx).unwrap().role(), Some(Role::ComboBox));
    }

    #[gpui_kit::test]
    async fn a_pulled_out_microphone_changes_the_picker_at_once(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let mut left = demo::microphones();
        left.remove(0);

        page.change_model(cx, |view_model, cx| view_model.list_microphones(left, cx));
        page.wait(STATUS_SETTLE, cx);

        let picker = page.find("Microphone", cx).unwrap();
        let shown = "Microphone (Demo K669), not connected";
        assert_eq!(picker.value(), Some(shown));
        assert!(page.find("Microphone unplugged", cx).is_some());
    }

    #[gpui_kit::test]
    async fn without_a_microphone_the_picker_says_so(cx: &mut TestAppContext) {
        let given = Given { microphones: Vec::new(), ..Default::default() };
        let page = TestPage::open(given, cx).await;

        let picker = page.find("Microphone", cx).unwrap();
        assert_eq!(picker.value(), Some("No microphone found"));
        assert!(page.find("No microphone", cx).is_some());
        page.press("tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Bypass"));
    }

    #[gpui_kit::test]
    async fn a_microphone_at_44_khz_leads_to_the_sound_settings(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let webcam = DeviceId::new("Webcam (Demo, 44.1 kHz)");

        page.change_model(cx, |view_model, cx| view_model.pick_microphone(&webcam, cx));
        page.wait(STATUS_SETTLE, cx);
        page.press("tab tab", cx);
        assert_eq!(
            page.focused(cx).unwrap().label(),
            Some("Open sound settings")
        );
        page.press("enter", cx);

        assert_eq!(cx.opened_url().as_deref(), Some("ms-settings:sound"));
    }

    #[gpui_kit::test]
    async fn with_nothing_installed_only_the_way_to_install_is_drawn(cx: &mut TestAppContext) {
        let given = Given {
            state_file: StateFile::Missing,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;

        assert!(page.find("Not installed", cx).is_some());
        assert_eq!(page.labels_of(Role::Group, cx), ["Setup"]);
        assert!(page.labels_of(Role::Switch, cx).is_empty());
        assert!(page.find("Microphone", cx).is_some());
    }

    #[gpui_kit::test]
    async fn linux_shows_the_whole_page_before_the_daemon_runs(cx: &mut TestAppContext) {
        let given = Given {
            system: System::Linux,
            state_file: StateFile::Missing,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;

        assert!(page.find("Daemon not set up", cx).is_some());
        let sections = ["Remove", "Tone", "Levels", "Test", "GPU", "Daemon"];
        assert_eq!(page.labels_of(Role::Group, cx), sections);
        page.press("tab tab enter", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        let command = "systemctl --user enable --now mic-settings";
        assert_eq!(copied.as_deref(), Some(command));

        page.press("tab space", cx);
        page.wait(SAVE_AFTER, cx);
        assert!(Settings::load(&page.files.settings).unwrap().bypass);
    }

    #[gpui_kit::test]
    async fn restoring_the_settings_hands_the_focus_to_bypass(cx: &mut TestAppContext) {
        let given = Given {
            state_file: StateFile::Damaged,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        let bypass = page.find("Bypass", cx).unwrap();
        assert_eq!(bypass.disabled(), Some(true));
        assert_eq!(
            bypass.description(),
            Some("Changes cannot be saved right now.")
        );

        page.press("tab tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Restore settings"));
        page.press("enter", cx);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);

        assert!(page.find("Settings restored", cx).is_some());
        assert_eq!(page.focused(cx).unwrap().label(), Some("Bypass"));
        assert_eq!(page.params_in_block(), Default::default());
    }

    #[gpui_kit::test]
    async fn a_slider_is_saved_once_after_it_rests(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.press("tab tab tab tab tab tab", cx);

        for _ in 0..3 {
            page.press("left", cx);
            page.wait(SAVE_AFTER - METER_FRAME, cx);
            assert!(!page.files.current_profile.exists());
        }
        page.wait(METER_FRAME, cx);

        assert!(page.files.current_profile.exists());
    }

    #[gpui_kit::test]
    async fn a_change_that_the_last_window_did_not_save_goes_to_disk(cx: &mut TestAppContext) {
        let params = ChainParams { bypass: true, ..Default::default() };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;

        page.wait(SAVE_AFTER, cx);

        assert!(Settings::load(&page.files.settings).unwrap().bypass);
    }

    #[gpui_kit::test]
    async fn closing_the_window_saves_at_once(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.press("tab tab space", cx);

        page.with_window(cx, |window, _| window.remove_window());

        assert!(Settings::load(&page.files.settings).unwrap().bypass);
    }

    #[gpui_kit::test]
    async fn a_hidden_window_does_not_look_at_the_host(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let mut host = Engine::open(Chain::new(Box::new(NullRemover)), &page.files.state);
        let mut work = |cx: &mut TestAppContext| {
            for _ in 0..10 {
                host.process(&[0.1; FRAME_SAMPLES], &mut [0.0; FRAME_SAMPLES]);
                page.wait(METER_FRAME, cx);
            }
        };

        cx.simulate_window_visibility_change(page.window, WindowVisibility::Hidden);
        cx.run_until_parked();
        work(cx);
        assert!(page.find("Ready", cx).is_some());

        cx.simulate_window_visibility_change(page.window, WindowVisibility::Visible);
        cx.run_until_parked();
        work(cx);
        assert!(page.find("Cleaning", cx).is_some());
    }

    #[gpui_kit::test]
    async fn in_a_low_window_the_focus_scrolls_the_head_away(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let window = page.window;
        cx.simulate_window_resize(window, size(px(480.0), px(480.0)));
        cx.run_until_parked();
        let levels = page.with_window(cx, |window, cx| {
            window.render_frame(cx);
            window.find("levels")
        });
        assert!(levels.visible());
        let picker_top = |cx: &mut TestAppContext| {
            let picker = page.find("Microphone", cx).unwrap();
            picker.bounds().top()
        };
        let top_before = picker_top(cx);

        page.press("tab tab tab tab tab tab", cx);

        let slider = page.focused(cx).unwrap();
        assert_eq!(slider.label(), Some("Strength in percent"));
        assert!(slider.visible());
        assert!(slider.bounds().bottom() <= levels.bounds().top());
        assert!(picker_top(cx) < top_before);
    }

    #[gpui_kit::test]
    async fn a_reader_finds_the_sentences_of_the_page(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        let window = page.window;
        let mut visual = gpui_kit::VisualTestContext::from_window(window, cx);
        visual.simulate_accessibility_activation();
        let tree = page.with_window(cx, |window, cx| {
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().unwrap()
        });

        for text in [
            "No app is using the cleaned microphone right now.",
            "Your voice, dropped things, eating and drinking stay.",
        ] {
            assert!(tree.contains(text), "{text} is not in {tree}");
        }
        assert!(!tree.contains("100%"), "the value is read twice");
    }
}
