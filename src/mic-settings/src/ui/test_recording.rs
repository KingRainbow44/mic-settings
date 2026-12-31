use gpui_kit::component::button::Button;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::model::{Mark, TestShown};
use crate::ui::notice::notice;
use crate::ui::reveal::{reveal, reveal_section};
use crate::ui::section::section;
use crate::ui::switch_row::SwitchRow;
use crate::ui::tokens::{GAP_GROUP, GAP_LABEL, PROSE_LINE};
use crate::ui::view_model::ViewModel;

/// Lets the user hear what apps hear, as a short recording or live.
pub struct TestRecording {
    view_model: Entity<ViewModel>,
    recorder_focus: FocusHandle,
    monitor_focus: FocusHandle,
    page: ScrollHandle,
    _subscription: Subscription,
}

impl TestRecording {
    pub fn new(view_model: Entity<ViewModel>, page: &ScrollHandle, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&view_model, |_, _, cx| cx.notify());

        Self {
            view_model,
            recorder_focus: cx.focus_handle(),
            monitor_focus: cx.focus_handle(),
            page: page.clone(),
            _subscription: subscription,
        }
    }

    /// One button for all states, so the focus stays when its label changes.
    fn button(&self, shown: &TestShown) -> impl IntoElement + use<> {
        let view_model = self.view_model.clone();

        Button::new("recorder")
            .label(shown.action.label())
            .accessibility_label(shown.action.spoken_name())
            .track_focus(&self.recorder_focus)
            .disabled(shown.blocker.is_some())
            // Kit has no other way to give a button a description.
            .when_some(shown.blocker, |this, reason| this.tooltip(reason))
            .on_click(move |_, _, cx| {
                view_model.update(cx, |view_model, cx| view_model.press_recorder(cx));
            })
    }

    fn monitor(&self, shown: &TestShown) -> impl IntoElement + use<> {
        let view_model = self.view_model.clone();

        SwitchRow::new("live-monitor", "Live monitor", shown.monitor_help.clone())
            .on(shown.monitor_is_on)
            .disabled(shown.blocker.is_some())
            .track_focus(&self.monitor_focus)
            .on_change(move |is_on, _, cx| {
                view_model.update(cx, |view_model, cx| view_model.switch_monitor(is_on, cx));
            })
    }
}

impl Render for TestRecording {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.view_model.read(cx).model().sound_test();
        // An ID for each, or the bar would run backwards from one to the other.
        let progress = shown.progress.map(|progress| {
            Progress::new(progress.name)
                .accessibility_label(progress.name)
                .value(progress.percent.into())
        });
        let text = if shown.text_is_failure {
            notice(
                "recorder-notice",
                Mark::Failed,
                shown.text.clone().into(),
                cx,
            )
            .into_any_element()
        } else {
            recorder_text(shown.text.clone().into(), cx).into_any_element()
        };
        let monitor_failure = shown
            .monitor_failure
            .clone()
            .map(|sentence| notice("monitor-notice", Mark::Failed, sentence.into(), cx));

        section("test", "Test", cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(GAP_LABEL)
                    .mb(GAP_GROUP)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .child(self.button(shown))
                            .child(reveal(&[&self.recorder_focus])),
                    )
                    .children(progress)
                    .child(text),
            )
            .child(self.monitor(shown))
            .children(monitor_failure)
            .child(
                LiveRegion::new("test-spoken", shown.spoken.clone())
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(reveal_section(
                &[&self.recorder_focus, &self.monitor_focus],
                &self.page,
            ))
    }
}

fn recorder_text(text: SharedString, cx: &App) -> impl IntoElement + use<> {
    div()
        .id("recorder-text")
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
        .text_xs()
        .line_height(relative(PROSE_LINE))
        .text_color(cx.theme().muted_foreground)
        .child(Text::new_inaccessible(text))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Role, TestAppContext};
    use mic_settings_devices::{DeviceError, DeviceId, RecorderState, StreamState};

    use crate::ui::demo;
    use crate::ui::test_page::{Given, TestPage};
    use crate::ui::tokens::METER_FRAME;

    const PLUG_ONE_IN: &str = "Needs a connected microphone.";

    fn focused_name(page: &TestPage, cx: &mut TestAppContext) -> String {
        let focused = page.focused(cx).unwrap();
        focused.label().unwrap().to_owned()
    }

    #[gpui_kit::test]
    async fn a_recording_is_made_and_heard_by_keyboard(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to("Record 10 s", cx);
        assert!(!page.streams.records());

        page.press("enter", cx);
        assert!(page.streams.records());
        assert_eq!(focused_name(&page, cx), "Stop recording");
        let recorded = Duration::from_secs(4);
        page.streams
            .set_recorder(RecorderState::Recording { recorded });
        page.wait(METER_FRAME, cx);
        assert!(page.find("Recording, 6 s left", cx).is_some());
        let bar = page.find("Recording", cx).unwrap();
        assert_eq!(bar.role(), Some(Role::ProgressIndicator));
        assert_eq!(bar.numeric_value(), Some(40.0));

        let played = Duration::from_secs(5);
        page.streams.set_recorder(RecorderState::Playing { played });
        page.wait(METER_FRAME, cx);
        assert_eq!(focused_name(&page, cx), "Stop playing");
        assert!(page.find("Playing, 5 of 10 s", cx).is_some());
        assert_eq!(
            page.find("Playing", cx).unwrap().numeric_value(),
            Some(50.0)
        );

        page.press("space", cx);
        assert!(!page.streams.records());
        assert_eq!(focused_name(&page, cx), "Record 10 s");
    }

    #[gpui_kit::test]
    async fn the_live_monitor_is_off_until_it_is_switched_on(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let monitor = page.find("Live monitor", cx).unwrap();
        assert_eq!(monitor.role(), Some(Role::Switch));
        assert_eq!(monitor.checked(), Some(false));
        assert!(!page.streams.monitors());

        page.tab_to("Live monitor", cx);
        page.press("space", cx);

        assert!(page.streams.monitors());
        let monitor = page.find("Live monitor", cx).unwrap();
        assert_eq!(monitor.checked(), Some(true));
        let help = "You hear Microphone (Demo K669). Closing this window turns this off.";
        assert_eq!(monitor.description(), Some(help));

        page.streams
            .set_monitor(StreamState::Failed(DeviceError::NoDefaultOutput));
        page.wait(METER_FRAME, cx);
        let monitor = page.find("Live monitor", cx).unwrap();
        assert_eq!(monitor.checked(), Some(false));
        let failure = "The live monitor stopped. Windows finds no speakers or headphones. Plug \
                       some in and turn it on again.";
        assert!(page.find(failure, cx).is_some());
    }

    #[gpui_kit::test]
    async fn the_keyboard_brings_all_of_the_section_into_view(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        for (name, section) in [("Record 10 s", "Test"), ("Use the GPU", "GPU")] {
            page.tab_to(name, cx);
            page.press("enter", cx);
            page.wait(METER_FRAME, cx);

            let view = page.with_window(cx, |window, _| window.find("page").bounds());
            let shown = page.find_as(Role::Group, section, cx).unwrap().bounds();
            assert!(
                shown.top() >= view.top(),
                "{section}: {shown:?} in {view:?}"
            );
            assert!(
                shown.bottom() <= view.bottom(),
                "{section}: {shown:?} in {view:?}"
            );
        }
    }

    #[gpui_kit::test]
    async fn a_microphone_pulled_out_closes_the_section_and_says_why(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to("Record 10 s", cx);
        page.press("enter", cx);
        let mut left = demo::microphones();
        left.remove(0);

        page.change_model(cx, |view_model, cx| view_model.list_microphones(left, cx));

        assert!(!page.streams.records());
        let failure = "Microphone (Demo K669) was unplugged. Plug it back in and record again.";
        assert!(page.find(failure, cx).is_some());
        for name in ["Record 10 s", "Live monitor"] {
            let control = page.find(name, cx).unwrap();
            assert_eq!(control.disabled(), Some(true), "{name}");
            assert_eq!(control.description(), Some(PLUG_ONE_IN), "{name}");
        }

        page.press("tab", cx);
        assert_eq!(focused_name(&page, cx), "Use the GPU");

        let all = demo::microphones();
        page.change_model(cx, |view_model, cx| view_model.list_microphones(all, cx));
        page.press("shift-tab shift-tab enter", cx);
        assert!(page.streams.records());
        assert!(page.find(failure, cx).is_none());
    }

    #[gpui_kit::test]
    async fn a_microphone_at_44_khz_cannot_be_tested(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let webcam = DeviceId::new("Webcam (Demo, 44.1 kHz)");

        page.change_model(cx, |view_model, cx| view_model.pick_microphone(&webcam, cx));

        let button = page.find("Record 10 s", cx).unwrap();
        let reason = "Needs the microphone at 48,000 Hz.";
        assert_eq!(button.disabled(), Some(true));
        assert_eq!(button.description(), Some(reason));
        assert!(page.find(reason, cx).is_some());
    }

    #[gpui_kit::test]
    async fn closing_the_window_ends_the_recording_and_the_monitor(cx: &mut TestAppContext) {
        for name in ["Record 10 s", "Live monitor"] {
            let page = TestPage::open(Given::default(), cx).await;
            page.tab_to(name, cx);
            page.press("enter", cx);
            assert!(page.streams.records() || page.streams.monitors());

            page.with_window(cx, |window, _| window.remove_window());

            assert!(
                !page.streams.records() && !page.streams.monitors(),
                "{name}"
            );
        }
    }
}
