use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::model::{
    AskedIn, Command, Fact, Notice, Press, Question, SLOW, SetupShown, StepButton, StepKind, System,
};
use crate::ui::notice::notice;
use crate::ui::reveal::{reveal, reveal_once, reveal_section};
use crate::ui::section::section;
use crate::ui::theme::main_button;
use crate::ui::tokens::{
    COPIED, DIALOG_WIDTH, GAP_GROUP, GAP_LABEL, GAP_PART, GAP_ROW, LABEL_COL, PROSE_LINE,
};
use crate::ui::view_model::{SetupAsked, ViewModel};

/// How mic-settings is installed on Windows, and how its daemon runs on Linux.
pub struct Setup {
    view_model: Entity<ViewModel>,
    page: ScrollHandle,
    install_focus: FocusHandle,
    repair_focus: FocusHandle,
    uninstall_focus: FocusHandle,
    copy_focus: FocusHandle,
    notice: Option<Notice>,
    /// Does the page still have to scroll to the notice?
    notice_is_new: Rc<Cell<bool>>,
    /// Runs while the button reads "Copied".
    copied: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl Setup {
    pub fn new(
        view_model: Entity<ViewModel>,
        page: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.observe(&view_model, |this, _, cx| this.follow_notice(cx)),
            cx.subscribe_in(&view_model, window, |this, _, asked, window, cx| {
                let kind = match asked {
                    SetupAsked::Repair => StepKind::Repair,
                    SetupAsked::MoveHere => StepKind::Move,
                };
                this.ask(kind, AskedIn::Status, window, cx);
            }),
        ];

        Self {
            view_model,
            page: page.clone(),
            install_focus: cx.focus_handle(),
            repair_focus: cx.focus_handle(),
            uninstall_focus: cx.focus_handle(),
            copy_focus: cx.focus_handle(),
            notice: None,
            notice_is_new: Rc::default(),
            copied: None,
            _subscriptions: subscriptions,
        }
    }

    /// Goes to the button of a step, unless it's closed or not there.
    pub fn focus_button(&self, kind: StepKind, window: &mut Window, cx: &mut App) {
        if self.is_open(kind, cx) {
            self.focus_of(kind).focus(window, cx);
        }
    }

    pub fn is_open(&self, kind: StepKind, cx: &App) -> bool {
        let shown = self.view_model.read(cx).model().setup_shown();
        let is_open = |button: &StepButton| button.kind == kind && button.press == Press::Open;

        shown.buttons.iter().any(is_open)
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        let handles = [
            &self.install_focus,
            &self.repair_focus,
            &self.uninstall_focus,
            &self.copy_focus,
        ];
        handles
            .iter()
            .any(|handle| handle.contains_focused(window, cx))
    }

    fn focus_of(&self, kind: StepKind) -> &FocusHandle {
        match kind {
            StepKind::Install => &self.install_focus,
            StepKind::Repair | StepKind::Move => &self.repair_focus,
            StepKind::Uninstall => &self.uninstall_focus,
        }
    }

    fn follow_notice(&mut self, cx: &mut Context<Self>) {
        let notice = self.view_model.read(cx).model().setup_shown().notice;
        if notice != self.notice {
            self.notice_is_new.set(notice.is_some());
            self.notice = notice;
        }
        cx.notify();
    }

    fn ask(&self, kind: StepKind, asked_in: AskedIn, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.view_model.read(cx).model().setup_question(kind) else {
            return;
        };
        let Question { step, title, body, confirm, is_primary } = question;
        let width = DIALOG_WIDTH.to_pixels(window.rem_size());
        let view_model = self.view_model.clone();

        window.open_alert_dialog(cx, move |question, window, cx| {
            let look = if is_primary {
                main_button(window)
            } else {
                ButtonVariant::Default
            };
            let (view_model, step) = (view_model.clone(), step.clone());
            question
                .title(title.clone())
                .description(body.clone())
                .confirm()
                .cancel_text("Cancel")
                .ok_text(confirm)
                .ok_variant(look)
                .width(width)
                .bg(cx.theme().popover)
                .on_ok(move |_, _, cx| {
                    let step = step.clone();
                    view_model.update(cx, |view_model, cx| {
                        view_model.start_step(step, asked_in, cx);
                    });
                    true
                })
        });
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn step_button(
        &self,
        button: &StepButton,
        help: Option<&'static str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let StepButton { kind, press } = *button;
        let is_closed = press == Press::Closed;

        Button::new(kind.spoken_name())
            .label(kind.label())
            .accessibility_label(kind.spoken_name())
            .track_focus(self.focus_of(kind))
            .when(kind == StepKind::Install, |this| {
                this.with_variant(main_button(window))
            })
            // A busy one keeps the focus and takes no press, a disabled one would lose it.
            .loading(press == Press::Busy)
            .disabled(is_closed)
            // Kit has no other way to give a button a description.
            .when_some(help.filter(|_| is_closed), |this, help| this.tooltip(help))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.ask(kind, AskedIn::Setup, window, cx);
            }))
    }

    fn command(&self, command: &Command, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = match self.copied {
            Some(_) => "Copied",
            None => "Copy command",
        };
        let text = command.text.clone();

        div()
            .relative()
            .flex()
            .flex_col()
            .gap(GAP_LABEL)
            .child(prose(command.sentence))
            .child(
                div()
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(text!(command.text.clone())),
            )
            .child(reveal(&[&self.copy_focus]))
            .child(
                div().flex().child(
                    Button::new("copy-setup-command")
                        .label(label)
                        .accessibility_label(command.spoken_name)
                        .track_focus(&self.copy_focus)
                        .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx))),
                ),
            )
    }
}

impl Render for Setup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let label = match model.system() {
            System::Windows => "Setup",
            System::Linux => "Daemon",
        };
        let SetupShown {
            facts,
            intro,
            buttons,
            help,
            is_slow,
            notice,
            command,
        } = model.setup_shown();
        let spoken = notice
            .as_ref()
            .map_or(SharedString::default(), |notice| notice.text.clone().into());
        let buttons: Vec<_> = buttons
            .iter()
            .map(|button| self.step_button(button, help, window, cx))
            .collect();
        let command = command.map(|command| self.command(&command, cx));
        let notice = notice.map(|shown| {
            div()
                .relative()
                .child(notice_line(shown, cx))
                .child(reveal_once(&self.notice_is_new, &self.page))
        });

        section("setup", label, cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(GAP_GROUP)
                    .when(!facts.is_empty(), |this| this.child(fact_rows(facts, cx)))
                    .children(intro.map(prose))
                    .when(!buttons.is_empty(), |this| {
                        this.child(
                            div()
                                .relative()
                                .flex()
                                .gap(GAP_LABEL)
                                .children(buttons)
                                .child(reveal(&[
                                    &self.install_focus,
                                    &self.repair_focus,
                                    &self.uninstall_focus,
                                ])),
                        )
                    })
                    .children(help.map(|help| small(help, cx)))
                    .when(is_slow, |this| this.child(prose(SLOW)))
                    .children(notice)
                    .children(command),
            )
            .child(
                LiveRegion::new("setup-spoken", spoken)
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(reveal_section(
                &[
                    &self.install_focus,
                    &self.repair_focus,
                    &self.uninstall_focus,
                    &self.copy_focus,
                ],
                &self.page,
            ))
    }
}

fn notice_line(shown: Notice, cx: &App) -> impl IntoElement + use<> {
    notice("setup-notice", shown.mark, shown.text.into(), cx)
}

fn prose(text: &'static str) -> impl IntoElement + use<> {
    div()
        .line_height(relative(PROSE_LINE))
        .child(text!(id = text, text))
}

fn small(text: &'static str, cx: &App) -> impl IntoElement + use<> {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text!(id = text, text))
}

/// A name and a value each, read as one sentence.
fn fact_rows(facts: Vec<Fact>, cx: &App) -> impl IntoElement + use<> {
    let color = cx.theme().muted_foreground;
    let rows = facts.into_iter().map(move |Fact { name, value }| {
        div()
            .id(name)
            .test_support()
            .role(Role::ListItem)
            .aria_label(format!("{name}: {value}"))
            .flex()
            .gap(GAP_ROW)
            .child(
                div()
                    .flex_none()
                    .w(LABEL_COL)
                    .text_color(color)
                    .child(Text::new_inaccessible(name.into())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Text::new_inaccessible(value.into())),
            )
    });

    div()
        .id("setup-facts")
        .role(Role::List)
        .aria_label("How it is set up")
        .flex()
        .flex_col()
        .gap(GAP_PART)
        .children(rows)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Pixels, Role, TestAppContext, px, size};
    use mic_settings_devices::{CaptureDevice, DeviceId, DeviceState};
    use mic_settings_state::{Settings, StateWriter};

    use crate::setup::verdict::{Cause, Remarks, Verdict};
    use crate::ui::demo;
    use crate::ui::model::{Daemon, Endpoint, Installation, SetupReading, Step, System};
    use crate::ui::test_page::{Given, StateFile, TestPage};
    use crate::ui::tokens::{METER_FRAME, SAVE_AGAIN, SETUP_LOOK, SETUP_SLOW, STATUS_SETTLE};

    const K669: &str = "Microphone (Demo K669)";
    const DONE: Verdict = Verdict::Installed(Remarks {
        lowered_protection: false,
        services_are_down: false,
    });

    fn k669() -> Endpoint {
        Endpoint { id: DeviceId::new(K669), name: K669.to_owned() }
    }

    fn standing(installation: Installation) -> SetupReading {
        SetupReading { installation, ..Default::default() }
    }

    fn installed() -> Given {
        Given {
            setup: standing(Installation::On(k669())),
            ..Default::default()
        }
    }

    fn not_installed() -> Given {
        Given {
            state_file: StateFile::Missing,
            setup: standing(Installation::Nowhere),
            ..Default::default()
        }
    }

    fn on_linux(setup: SetupReading) -> Given {
        Given { system: System::Linux, setup, ..Default::default() }
    }

    fn focus(page: &TestPage, cx: &mut TestAppContext) -> Option<String> {
        let focused = page.focused(cx)?;
        focused.label().map(str::to_owned)
    }

    fn clipboard(cx: &mut TestAppContext) -> String {
        cx.read_from_clipboard().unwrap().text().unwrap()
    }

    /// Ends the step and lets the status settle.
    fn end(page: &TestPage, verdict: Verdict, installation: Installation, cx: &mut TestAppContext) {
        page.setup.end(verdict, standing(installation));
        page.wait(STATUS_SETTLE + METER_FRAME * 2, cx);
    }

    async fn open_at(height: f32, given: Given, cx: &mut TestAppContext) -> TestPage {
        let page = TestPage::open(given, cx).await;
        cx.simulate_window_resize(page.window, size(px(480.0), px(height)));
        cx.run_until_parked();

        page
    }

    #[gpui_kit::test]
    async fn an_install_by_keyboard_opens_the_page_and_leads_to_bypass(cx: &mut TestAppContext) {
        for height in [864.0, 480.0] {
            let page = open_at(height, not_installed(), cx).await;
            assert_eq!(focus(&page, cx).as_deref(), Some("Install"));

            page.press("enter", cx);
            let title = "Install on “Microphone (Demo K669)”?";
            let question = page.find(title, cx).unwrap();
            assert_eq!(question.role(), Some(Role::AlertDialog));
            assert!(question.description().unwrap().contains("All sound stops"));
            assert_eq!(focus(&page, cx).as_deref(), Some("Cancel"));
            page.press("enter", cx);
            assert!(page.setup.steps().is_empty());
            assert_eq!(focus(&page, cx).as_deref(), Some("Install"));

            page.press("enter tab enter", cx);
            assert_eq!(page.setup.steps(), [Step::Install(k669())]);
            page.wait(STATUS_SETTLE + METER_FRAME, cx);
            assert!(page.find("Waiting for permission", cx).is_some());
            assert_eq!(focus(&page, cx).as_deref(), Some("Install"));
            page.setup.permit();
            page.wait(STATUS_SETTLE + METER_FRAME, cx);
            assert!(page.find("Installing", cx).is_some());

            StateWriter::create(&page.files.state, &Default::default()).unwrap();
            end(&page, DONE, Installation::On(k669()), cx);
            let sentence = "Installed. Apps that already use the microphone may need to stop and \
                            start it.";
            let notice = page.find_as(Role::Status, sentence, cx).unwrap();
            // A low window shows its top instead, where the status says that all is well.
            assert_eq!(notice.visible(), height > 480.0);
            let view = page.with_window(cx, |window, _| window.find("page").bounds());
            for label in ["Microphone", "Ready", "Bypass"] {
                let part = page.find(label, cx).unwrap().bounds();
                let is_shown = height > 480.0 || part.top() >= view.top();
                assert!(is_shown, "{label} is at {part:?} in {view:?}");
            }
            assert_eq!(page.spoken("setup-spoken", cx).as_deref(), Some(sentence));
            assert_eq!(focus(&page, cx).as_deref(), Some("Bypass"));
            assert!(page.find("Ready", cx).is_some());
        }
    }

    #[gpui_kit::test]
    async fn an_uninstall_leads_back_to_install(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;
        page.tab_to("Uninstall", cx);

        page.press("enter tab enter", cx);
        assert_eq!(
            page.setup.steps(),
            [Step::Uninstall { name: K669.to_owned() }]
        );
        page.wait(STATUS_SETTLE + METER_FRAME, cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Uninstall"));
        for control in ["Repair", "Bypass", "Use the GPU", "Microphone"] {
            let control = page.find(control, cx).unwrap();
            assert_eq!(control.disabled(), Some(true), "{:?}", control.label());
        }

        end(&page, Verdict::Uninstalled, Installation::Nowhere, cx);
        assert_eq!(page.labels_of(Role::Group, cx), ["Setup"]);
        assert_eq!(focus(&page, cx).as_deref(), Some("Install"));
        let sentence = "Uninstalled. Every app gets the plain microphone again.";
        assert!(page.find_as(Role::Status, sentence, cx).is_some());
        assert_eq!(page.spoken("setup-spoken", cx).as_deref(), Some(sentence));
    }

    /// What Windows lists while its audio services start again.
    fn all_absent() -> Vec<CaptureDevice> {
        let mut microphones = demo::microphones();
        for microphone in &mut microphones {
            microphone.state = DeviceState::Absent;
        }

        microphones
    }

    fn list(page: &TestPage, microphones: Vec<CaptureDevice>, cx: &mut TestAppContext) {
        page.change_model(cx, |view_model, cx| {
            view_model.list_microphones(microphones, cx);
        });
    }

    /// Uninstalls, and the page shrinks before Windows lists a microphone again.
    async fn uninstalled_without_a_microphone(cx: &mut TestAppContext) -> TestPage {
        let page = TestPage::open(installed(), cx).await;
        page.tab_to("Uninstall", cx);
        page.press("enter tab enter", cx);
        page.setup.permit();
        list(&page, all_absent(), cx);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);

        end(&page, Verdict::Uninstalled, Installation::Nowhere, cx);
        assert_eq!(page.labels_of(Role::Group, cx), ["Setup"]);
        assert_eq!(focus(&page, cx).as_deref(), Some("Microphone"));

        page
    }

    #[gpui_kit::test]
    async fn an_uninstall_leads_to_install_as_soon_as_the_microphone_is_back(
        cx: &mut TestAppContext,
    ) {
        let page = uninstalled_without_a_microphone(cx).await;

        list(&page, demo::microphones(), cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Install"));

        // Only once, a microphone that comes and goes later moves nothing.
        page.press("tab", cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Microphone"));
        list(&page, all_absent(), cx);
        list(&page, demo::microphones(), cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Microphone"));
    }

    #[gpui_kit::test]
    async fn a_microphone_that_is_back_takes_nobody_out_of_the_open_list(cx: &mut TestAppContext) {
        let page = uninstalled_without_a_microphone(cx).await;
        page.press("enter", cx);

        list(&page, demo::microphones(), cx);
        page.press("down enter", cx);

        let picker = page.find("Microphone", cx).unwrap();
        assert_eq!(picker.value(), Some("Headset (Demo)"));
    }

    #[gpui_kit::test]
    async fn an_uninstall_from_outside_takes_the_focus_to_what_is_left(cx: &mut TestAppContext) {
        let plugged_in = demo::microphones;
        for (at_start, then, control, expected) in [
            (plugged_in(), plugged_in(), "Live monitor", "Install"),
            (plugged_in(), plugged_in(), "Profile", "Install"),
            (plugged_in(), Vec::new(), "Bypass", "Microphone"),
            (Vec::new(), Vec::new(), "Bypass", "Microphone"),
        ] {
            let page = TestPage::open(Given { microphones: at_start, ..installed() }, cx).await;
            page.tab_to(control, cx);
            page.change_model(cx, |view_model, cx| view_model.list_microphones(then, cx));

            page.setup.set_reading(standing(Installation::Nowhere));
            page.wait(SETUP_LOOK + STATUS_SETTLE, cx);
            assert_eq!(page.labels_of(Role::Group, cx), ["Setup"]);
            page.change_model(cx, |view_model, cx| {
                view_model.list_microphones(plugged_in(), cx);
            });

            assert_eq!(focus(&page, cx).as_deref(), Some(expected), "{control}");
            page.press("tab", cx);
            assert_ne!(focus(&page, cx).as_deref(), Some(expected), "Tab is dead");
        }
    }

    #[gpui_kit::test]
    async fn a_step_that_failed_leaves_the_focus_and_opens_every_control(cx: &mut TestAppContext) {
        for height in [864.0, 480.0] {
            let page = open_at(height, installed(), cx).await;
            page.tab_to("Repair", cx);
            for verdict in [
                Verdict::PermissionRefused,
                Verdict::PermissionRefused,
                Verdict::NotStarted(Cause::AlreadyRunning),
                Verdict::RolledBack(Cause::NotLoaded),
                Verdict::ChangesLeft(Cause::Registry),
                Verdict::NoAudioService,
                Verdict::NoAnswer,
            ] {
                page.press("enter tab enter", cx);
                page.wait(METER_FRAME, cx);
                assert_eq!(page.spoken("setup-spoken", cx), None);
                page.press("enter space", cx);
                assert!(page.labels_of(Role::AlertDialog, cx).is_empty());

                end(&page, verdict, Installation::On(k669()), cx);
                assert_eq!(focus(&page, cx).as_deref(), Some("Repair"));
                let spoken = page.spoken("setup-spoken", cx).unwrap();
                let notice = page.find_as(Role::Status, &spoken, cx).unwrap();
                assert!(notice.visible(), "{spoken} is out of sight at {height}");
                for control in ["Uninstall", "Bypass", "Use the GPU"] {
                    let control = page.find(control, cx).unwrap();
                    assert_ne!(control.disabled(), Some(true), "{verdict:?}");
                }
            }
            assert_eq!(page.setup.steps().len(), 7);
        }
    }

    #[gpui_kit::test]
    async fn an_install_that_left_changes_offers_uninstall(cx: &mut TestAppContext) {
        let page = TestPage::open(not_installed(), cx).await;
        page.press("enter tab enter", cx);

        let left = Verdict::ChangesLeft(Cause::NotLoaded);
        end(&page, left, Installation::Nowhere, cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Install"));
        page.press("tab", cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Uninstall"));

        page.press("shift-tab enter tab enter", cx);
        // Kit gives the focus back once the question has faded out.
        page.wait(STATUS_SETTLE, cx);
        end(&page, left, Installation::Unfinished(k669()), cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Uninstall"));
        assert!(page.find("Setup not finished", cx).is_some());
    }

    #[gpui_kit::test]
    async fn without_a_microphone_install_is_closed_and_says_why(cx: &mut TestAppContext) {
        let given = Given { microphones: Vec::new(), ..not_installed() };
        let page = TestPage::open(given, cx).await;

        let install = page.find("Install", cx).unwrap();
        assert_eq!(install.disabled(), Some(true));
        assert_eq!(install.description(), Some("Plug in a microphone first."));
    }

    #[gpui_kit::test]
    async fn repair_in_the_status_asks_and_mends_what_an_update_wiped(cx: &mut TestAppContext) {
        let setup = standing(Installation::Wiped(k669()));
        let page = TestPage::open(Given { setup, ..Default::default() }, cx).await;
        assert!(page.find("Removed by an update", cx).is_some());

        page.press("tab tab enter", cx);
        assert!(
            page.find("Repair on “Microphone (Demo K669)”?", cx)
                .is_some()
        );
        page.press("escape", cx);
        assert_eq!(focus(&page, cx).as_deref(), Some("Repair"));
        page.press("enter tab enter", cx);
        assert_eq!(page.setup.steps(), [Step::Repair { name: K669.to_owned() }]);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);

        end(&page, DONE, Installation::On(k669()), cx);
        assert!(page.find("Ready", cx).is_some());
        assert_eq!(focus(&page, cx).as_deref(), Some("Bypass"));
    }

    #[gpui_kit::test]
    async fn the_button_in_the_status_stays_busy_for_the_step_that_it_started(
        cx: &mut TestAppContext,
    ) {
        let page = TestPage::open(installed(), cx).await;
        page.press("tab enter down enter", cx);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);
        page.press("tab", cx);
        let moves = |page: &TestPage, cx: &mut TestAppContext| {
            let buttons = page.labels_of(Role::Button, cx);
            buttons.iter().any(|label| label == "Move here")
        };

        for state in ["Waiting for permission", "Moving"] {
            page.press("enter tab enter", cx);
            page.wait(STATUS_SETTLE + METER_FRAME, cx);
            if state == "Moving" {
                page.setup.permit();
                page.wait(STATUS_SETTLE + METER_FRAME, cx);
            }
            assert!(page.find(state, cx).is_some());
            assert_eq!(focus(&page, cx).as_deref(), Some("Move here"));
            page.press("enter", cx);
            assert!(page.labels_of(Role::AlertDialog, cx).is_empty());
            end(
                &page,
                Verdict::PermissionRefused,
                Installation::On(k669()),
                cx,
            );
            assert_eq!(focus(&page, cx).as_deref(), Some("Move here"));
        }

        page.tab_to("Uninstall", cx);
        page.press("enter tab enter", cx);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);
        assert!(page.find("Waiting for permission", cx).is_some());
        assert!(!moves(&page, cx));
    }

    #[gpui_kit::test]
    async fn an_inactive_window_draws_no_primary_setup_button(cx: &mut TestAppContext) {
        for keys in ["", "tab tab enter"] {
            let page = TestPage::open(not_installed(), cx).await;
            page.press(keys, cx);
            // The question fades in.
            page.wait(STATUS_SETTLE, cx);
            assert_eq!(
                page.labels_of(Role::AlertDialog, cx).len(),
                keys.len().min(1)
            );
            assert!(page.is_primary("Install", cx));

            page.deactivate(cx);
            assert!(!page.is_primary("Install", cx), "after {keys:?}");
        }
    }

    #[gpui_kit::test]
    async fn under_a_long_status_the_recorder_still_has_room_around_it(cx: &mut TestAppContext) {
        const GAP: Pixels = px(8.0);

        for installation in [
            Installation::Wiped(k669()),
            Installation::Moved { to: k669() },
        ] {
            let page = TestPage::open(Given { setup: standing(installation), ..installed() }, cx);
            let page = page.await;
            cx.simulate_window_resize(page.window, size(px(480.0), px(704.0)));
            cx.run_until_parked();

            for (before, key) in [
                ("Output level in decibels", "tab"),
                ("Live monitor", "shift-tab"),
            ] {
                page.tab_to(before, cx);
                page.press(key, cx);
                let button = page.focused(cx).unwrap();
                assert_eq!(button.label(), Some("Record 10 s"));
                let (at, view) = (
                    button.bounds(),
                    page.with_window(cx, |window, _| window.find("page").bounds()),
                );
                let has_room = at.top() - GAP >= view.top() && at.bottom() + GAP <= view.bottom();
                assert!(has_room, "it is at {at:?} in {view:?} after {key}");
            }
        }
    }

    #[gpui_kit::test]
    async fn move_here_moves_to_the_chosen_microphone_and_saves_it_first(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;
        page.press("tab enter down enter", cx);
        page.wait(STATUS_SETTLE + METER_FRAME, cx);
        assert!(page.find("Installed on another microphone", cx).is_some());

        page.press("tab enter", cx);
        assert!(page.find("Move to “Headset (Demo)”?", cx).is_some());
        // Fresher than the wait before a save, which the step would overtake.
        page.press("escape", cx);
        page.change_model(cx, |view_model, cx| {
            view_model.change(|params| params.bypass = true, cx);
        });
        page.press("enter tab enter", cx);
        assert!(Settings::load(&page.files.settings).unwrap().bypass);

        let name = "Headset (Demo)".to_owned();
        let headset = Endpoint { id: DeviceId::new("Headset (Demo)"), name };
        assert_eq!(page.setup.steps(), [Step::Move(headset.clone())]);
        end(&page, DONE, Installation::On(headset), cx);
        assert!(page.find("Moved to Headset (Demo).", cx).is_some());
    }

    #[gpui_kit::test]
    async fn a_save_that_fails_right_before_a_step_is_shown_and_tried_again(
        cx: &mut TestAppContext,
    ) {
        let page = TestPage::open(installed(), cx).await;
        // A folder in its place can't be replaced by a file.
        let in_the_way = page.files.settings.join("in the way");
        std::fs::create_dir_all(&in_the_way).unwrap();
        page.press("tab tab space", cx);
        page.tab_to("Repair", cx);
        page.press("enter tab enter", cx);
        assert_eq!(page.setup.steps().len(), 1);

        end(&page, DONE, Installation::On(k669()), cx);
        assert!(page.find("Settings not saved", cx).is_some());

        std::fs::remove_dir_all(&page.files.settings).unwrap();
        page.wait(SAVE_AGAIN, cx);
        assert!(Settings::load(&page.files.settings).unwrap().bypass);
    }

    #[gpui_kit::test]
    async fn a_slow_step_says_so_under_the_buttons(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;
        page.tab_to("Repair", cx);
        page.press("enter tab enter", cx);
        page.setup.permit();

        page.wait(SETUP_SLOW - Duration::from_secs(1), cx);
        assert!(!page.reads("This takes longer than usual.", cx));
        page.wait(Duration::from_secs(2), cx);
        assert!(page.reads("This takes longer than usual.", cx));
    }

    #[gpui_kit::test]
    async fn the_uninstall_command_is_copied_as_it_is_shown(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;

        page.tab_to("Copy uninstall command", cx);
        page.press("enter", cx);

        let program = page.files.program.display();
        assert_eq!(clipboard(cx), format!("& \"{program}\" uninstall"));
    }

    #[gpui_kit::test]
    async fn closing_the_window_during_a_step_only_stops_the_watching(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;
        page.tab_to("Repair", cx);
        page.press("enter tab enter", cx);
        assert!(page.setup.is_watched());

        page.with_window(cx, |window, _| window.remove_window());

        assert!(!page.setup.is_watched());
        assert_eq!(page.setup.steps().len(), 1);
    }

    #[gpui_kit::test]
    async fn the_walk_ends_in_the_daemon_section_on_linux(cx: &mut TestAppContext) {
        let running = SetupReading { daemon: Daemon::Running, ..Default::default() };
        for height in [864.0, 480.0] {
            let page = open_at(height, on_linux(running.clone()), cx).await;
            assert!(page.find("Ready", cx).is_some());

            page.press("tab shift-tab", cx);
            assert_eq!(focus(&page, cx).as_deref(), Some("Copy stop command"));
            page.press("enter", cx);
            let command = "systemctl --user disable --now mic-settings";
            assert_eq!(clipboard(cx), command);
            page.press("shift-tab", cx);
            assert_eq!(focus(&page, cx).as_deref(), Some("Live monitor"));
        }
    }

    #[gpui_kit::test]
    async fn a_silent_daemon_is_told_by_the_status_alone(cx: &mut TestAppContext) {
        let silent = SetupReading {
            daemon: Daemon::Running,
            is_silent: true,
            ..Default::default()
        };
        let page = TestPage::open(on_linux(silent), cx).await;

        assert!(page.find("Not cleaning", cx).is_some());
        assert!(page.reads("because the daemon cannot use the chosen microphone.", cx));

        assert_eq!(page.spoken("setup-spoken", cx), None);
    }

    #[gpui_kit::test]
    async fn a_reader_finds_the_facts_and_the_sentences(cx: &mut TestAppContext) {
        let page = TestPage::open(installed(), cx).await;

        for text in [
            "Installed on: Microphone (Demo K669)",
            "Added delay: known once an app uses the microphone",
            "You can also uninstall without this window.",
        ] {
            assert!(page.reads(text, cx), "{text}");
        }
        assert_eq!(demo::microphones()[0].name, K669);
    }
}
