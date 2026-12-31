use gpui_kit::component::button::Button;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, ThemeStyled as _, TitleBar,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mic_settings_devices::DeviceWatcher;
use tracing::warn;

use crate::record::take::Label;
use crate::record::tape::Press;
use crate::ui::closed_picker::keep_focus;
use crate::ui::model::{Mark, System};
use crate::ui::recorder::labels::{self, LabelEntry};
use crate::ui::recorder::level::LevelLine;
use crate::ui::recorder::model::{Pressed, Recorder};
use crate::ui::recorder::words::{Face, KEEP_HELP, KEEP_NAMES, StatusShape, TimeWords};
use crate::ui::reveal::{FollowFocus, reveal};
use crate::ui::section::heading;
use crate::ui::status_line::icon;
use crate::ui::theme;
use crate::ui::tokens::{
    DONE_ICON, GAP_LABEL, GAP_PART, LINE, METER_FRAME, PAGE_INSET, PROSE_LINE, RECORD_DOT,
    RECORDER_COLUMN, RECORDER_SMALL_BELOW, STATUS_ICON,
};

pub const WINDOW_TITLE: &str = "mic-settings recorder";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Full,
    Small,
}

impl Layout {
    fn of(window: &Window) -> Self {
        if window.viewport_size().height < RECORDER_SMALL_BELOW.to_pixels(window.rem_size()) {
            Self::Small
        } else {
            Self::Full
        }
    }
}

/// Whether the system tells us that a microphone came or went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watching {
    TheSystem,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "tests bring their own microphones")
    )]
    Nothing,
}

/// The one page of the recorder. It listens for as long as it lives, seen or not.
pub struct RecorderPage {
    recorder: Recorder,
    system: System,
    face: Face,
    layout: Layout,
    level: Entity<LevelLine>,
    picker: Entity<SelectState<SearchableVec<LabelEntry>>>,
    picked: Vec<LabelEntry>,
    label_focus: [FocusHandle; Label::ALL.len()],
    record_focus: FocusHandle,
    keep_focus: [FocusHandle; KEEP_NAMES.len()],
    undo_focus: FocusHandle,
    scroll: ScrollHandle,
    follow_focus: FollowFocus,
    status_spoken: SharedString,
    label_spoken: SharedString,
    /// At most one errand to the disk at a time.
    disk: Option<Task<()>>,
    microphone: Option<Task<()>>,
    _listening: Task<()>,
    _watching: Option<Task<()>>,
    _subscriptions: [Subscription; 6],
}

impl RecorderPage {
    pub fn new(
        recorder: Recorder,
        system: System,
        watching: Watching,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| SelectState::new(SearchableVec::new([]), None, window, cx));
        let page = cx.weak_entity();
        let subscriptions = [
            cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
                let SelectEvent::Confirm(picked) = event;
                if let Some(index) = picked {
                    this.choose(*index, window, cx);
                }
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                page.update(cx, |this, cx| this.key(&event.keystroke, window, cx))
                    .ok();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.follow_activation(window, cx);
            }),
            cx.observe_window_bounds(window, |this, window, cx| this.show(window, cx)),
            cx.on_release(|this, cx| this.close(cx)),
            cx.on_app_quit(|this, cx| {
                this.close(cx);
                async {}
            }),
        ];
        let listening = cx.spawn_in(window, async move |this, cx| {
            while this
                .update_in(cx, |this, window, cx| this.look(window, cx))
                .is_ok()
            {
                cx.background_executor().timer(METER_FRAME).await;
            }
        });

        let scroll = ScrollHandle::new();
        let handle = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);

        Self {
            face: Face::of(&recorder, system),
            recorder,
            system,
            layout: Layout::of(window),
            level: cx.new(|_| LevelLine::default()),
            picker,
            picked: Vec::new(),
            label_focus: std::array::from_fn(|_| handle(cx)),
            record_focus: handle(cx),
            keep_focus: std::array::from_fn(|_| handle(cx)),
            undo_focus: handle(cx),
            follow_focus: FollowFocus::new(scroll.clone()),
            scroll,
            status_spoken: SharedString::default(),
            label_spoken: SharedString::default(),
            disk: None,
            microphone: None,
            _listening: listening,
            _watching: (watching == Watching::TheSystem).then(|| watch_devices(cx)),
            _subscriptions: subscriptions,
        }
    }

    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.recorder.look(now);
        let heard = self.recorder.take_heard_level();
        // Nobody sees a hidden window, but the sound goes on.
        if window.is_visible() {
            self.level.update(cx, |level, cx| level.see(heard, now, cx));
        }

        self.after_change(window, cx);
    }

    /// Everything that changes the recorder ends here.
    fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_microphone(window, cx);
        self.ask_disk(window, cx);
        self.show(window, cx);
    }

    fn ask_microphone(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(job) = self.recorder.take_microphone_job(now) else {
            return;
        };

        self.microphone = Some(cx.spawn_in(window, async move |this, cx| {
            let answer = cx.background_spawn(async move { job.run() }).await;
            this.update_in(cx, |this, window, cx| {
                let now = cx.background_executor().now();
                this.recorder.microphone_answered(answer, now);
                this.after_change(window, cx);
            })
            .ok();
        }));
    }

    fn ask_disk(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.disk.is_some() || !self.recorder.disk().has_work() {
            return;
        }

        let disk = self.recorder.disk().clone();
        self.disk = Some(cx.spawn_in(window, async move |this, cx| {
            let answers = cx.background_spawn(async move { disk.work() }).await;
            this.update_in(cx, |this, window, cx| {
                this.disk = None;
                this.recorder.disk_answered(answers);
                this.after_change(window, cx);
            })
            .ok();
        }));
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = Layout::of(window);
        let face = Face::of(&self.recorder, self.system);
        if face == self.face && layout == self.layout && !self.picked.is_empty() {
            return;
        }

        if let Some(spoken) = face.status_spoken(self.recorder.status()) {
            self.status_spoken = spoken.into();
        }
        self.face = face;
        self.layout = layout;
        self.fill_picker(window, cx);
        self.move_focus(window, cx);
        cx.notify();
    }

    /// An open list keeps its place unless something in it really changed.
    fn fill_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let labels = self.face.labels.iter().enumerate();
        let entries: Vec<_> = labels
            .map(|(index, words)| LabelEntry { index, text: words.short.clone().into() })
            .collect();
        let chosen = self.face.chosen;
        let is_new = entries != self.picked;
        self.picker.update(cx, |picker, cx| {
            if is_new {
                picker.set_items(SearchableVec::new(entries.clone()), window, cx);
            }
            if is_new || picker.selected_value() != Some(&chosen) {
                picker.set_selected_value(&chosen, window, cx);
            }
        });
        self.picked = entries;
    }

    /// Hands the focus on when the control that has it is not drawn any more.
    fn move_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let is_small = self.layout == Layout::Small;
        let has_picker = is_small && !self.face.is_refused;
        let picker = self.picker.focus_handle(cx);
        let chosen_label = &self.label_focus[self.face.chosen];

        let on_a_label = self
            .label_focus
            .iter()
            .any(|label| label.is_focused(window));
        let on_a_length = self.keep_focus.iter().any(|keep| keep.is_focused(window));
        let next = if on_a_label && has_picker {
            &picker
        } else if picker.contains_focused(window, cx) && !is_small {
            chosen_label
        } else if (on_a_label && is_small)
            || (picker.contains_focused(window, cx) && !has_picker)
            || (on_a_length && is_small && self.face.is_refused)
            || (self.undo_focus.is_focused(window) && !self.face.has_undo)
        {
            &self.record_focus
        } else {
            return;
        };
        next.focus(window, cx);
    }

    fn follow_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if window.is_window_active() {
            theme::read_system_again(cx);
            self.recorder.came_to_front(now);
        } else {
            self.recorder.mouse_is_up(now);
        }
        self.after_change(window, cx);
        // The title gets its other color.
        cx.notify();
    }

    fn press(&mut self, press: Press, cx: &mut Context<Self>) {
        self.recorder.press(press, cx.background_executor().now());
    }

    fn mouse_is_up(&mut self, cx: &mut Context<Self>) {
        self.recorder.mouse_is_up(cx.background_executor().now());
    }

    fn key(&mut self, stroke: &Keystroke, window: &Window, cx: &mut Context<Self>) {
        if self.uses_key(&stroke.key, window, cx) {
            self.press(Press::Key, cx);
        }
    }

    /// Does this key do something here? Any other one is only typed, and a take may want it.
    fn uses_key(&self, key: &str, window: &Window, cx: &App) -> bool {
        let is_free = self.recorder.can_choose();
        let has_focus = |handles: &[FocusHandle]| handles.iter().any(|one| one.is_focused(window));
        let on_a_button = self.record_focus.is_focused(window)
            || is_free && (has_focus(&self.keep_focus) || self.undo_focus.is_focused(window));
        let on_a_label = is_free && has_focus(&self.label_focus);
        let on_the_picker = is_free && self.picker.focus_handle(cx).contains_focused(window, cx);

        match key {
            "tab" => true,
            "space" | "enter" => on_a_button || on_the_picker,
            "up" | "down" | "left" | "right" => on_a_label || on_the_picker,
            "escape" => on_the_picker,
            _ => false,
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.recorder.choose(Label::ALL[index]);
        self.show(window, cx);
        self.label_spoken = self.face.label_spoken().into();
    }

    fn start_or_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self.recorder.is_taking() {
            self.recorder.stop(now);
        } else {
            self.recorder.start(now);
        }
        self.after_change(window, cx);
    }

    fn keep(&mut self, length: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.recorder.keep(length, cx.background_executor().now());
        self.after_change(window, cx);
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recorder.undo(cx.background_executor().now());
        self.record_focus.focus(window, cx);
        self.after_change(window, cx);
    }

    /// The window closes, and nothing in the background would run any more.
    fn close(&mut self, cx: &App) {
        self.recorder.close(cx.background_executor().now());
    }
}

/// Lists the microphones again when one comes or goes.
fn watch_devices(cx: &mut Context<RecorderPage>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let (changed, changes) = async_channel::bounded(1);
        let watcher = cx
            .background_spawn(async move {
                DeviceWatcher::start(move |_| {
                    // A full channel already makes us look once more.
                    let _ = changed.try_send(());
                })
            })
            .await;
        if let Err(error) = &watcher {
            warn!("a new microphone will show up a little later: {error}");
        }

        while changes.recv().await.is_ok() {
            let told = this.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                this.recorder.devices_changed(now);
            });
            if told.is_err() {
                return;
            }
        }
    })
}

impl RecorderPage {
    fn status(&self, cx: &App) -> impl IntoElement + use<> {
        let status = &self.face.status;
        let theme = cx.theme();
        let shape = match status.shape {
            StatusShape::Icon(mark) => icon(mark, cx).into_any_element(),
            StatusShape::Dot => div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(STATUS_ICON)
                .mt_0p5()
                .child(
                    div()
                        .size(RECORD_DOT)
                        .rounded_full_style(cx)
                        .bg(theme.primary),
                )
                .into_any_element(),
        };
        let mono = theme.mono_font_family.clone();
        let time = self.face.time.clone().map(|time| match time {
            TimeWords::OfTake(time) => div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(mono)
                .child(text!(id = "take-time", time)),
            TimeWords::InMemory(time) => div()
                .text_xs()
                .flex()
                .gap(GAP_PART)
                .child(
                    div()
                        .font_family(mono)
                        .child(text!(id = "memory-time", time)),
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(text!(id = "in-memory", "in memory")),
                ),
        });

        div()
            .id("status")
            .test_support()
            .role(Role::Status)
            .aria_label(status.title)
            .flex()
            .items_center()
            .w_full()
            .gap(GAP_LABEL)
            .line_height(relative(LINE))
            .child(shape)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Text::new_inaccessible(status.title.into())),
            )
            .children(time)
    }

    fn label_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.weak_entity();
        let on_choose = move |index: usize, window: &mut Window, cx: &mut App| {
            page.update(cx, |this, cx| this.choose(index, window, cx))
                .ok();
        };

        let list = labels::list(
            &self.face.labels,
            self.face.chosen,
            !self.face.can_choose,
            &self.label_focus,
            on_choose,
            window,
            cx,
        );
        let focus: Vec<_> = self.label_focus.iter().collect();

        part("label", "Label", cx)
            .child(labels::heads(heading("label", "Label", cx), cx))
            .child(list)
            .child(
                caption(self.face.what_belongs)
                    .mt(GAP_PART)
                    .min_h(lines(2.0)),
            )
            .child(caption(self.face.hint).text_color(cx.theme().muted_foreground))
            .child(reveal(&focus))
    }

    fn label_picker(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let is_disabled = !self.face.can_choose;
        let picker = Select::new(&self.picker)
            .id("label-picker")
            .accessibility_label("Label")
            .disabled(is_disabled);
        let focus = self.picker.focus_handle(cx);

        div()
            .relative()
            .w_full()
            .child(keep_focus("Label", picker, &focus, is_disabled, window).into_any_element())
            .child(reveal(&[&focus]))
    }

    /// One button for both, so the focus stays when its label changes.
    fn record_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_taking = self.face.is_taking;
        let is_saving = self.face.pressed == Some(Pressed::Stop);
        let (label, spoken) = if is_taking {
            ("Stop", "Stop recording")
        } else {
            ("Start", "Start recording")
        };

        div()
            .relative()
            .w_full()
            .child(
                Button::new("record")
                    .label(label)
                    .accessibility_label(spoken)
                    .track_focus(&self.record_focus)
                    .w_full()
                    .loading(is_saving)
                    .disabled(!is_taking && !is_saving && !self.face.can_record)
                    .on_click(cx.listener(|this, _, window, cx| this.start_or_stop(window, cx))),
            )
            .child(reveal(&[&self.record_focus]))
    }

    fn keep_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let buttons = KEEP_NAMES
            .into_iter()
            .zip(&self.keep_focus)
            .enumerate()
            .map(|(length, ((label, spoken), focus))| {
                let is_saving = self.face.pressed == Some(Pressed::Keep(length));
                let button = Button::new(("keep", length))
                    .label(label)
                    .accessibility_label(spoken)
                    .track_focus(focus)
                    .loading(is_saving)
                    .disabled(!is_saving && !self.face.can_record)
                    .w_full()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.keep(length, window, cx);
                    }));
                div().flex_1().child(button)
            });
        let focus: Vec<_> = self.keep_focus.iter().collect();

        div()
            .relative()
            .flex()
            .items_center()
            .w_full()
            .gap(GAP_LABEL)
            .child(div().flex_none().child(text!("Keep the last")))
            .children(buttons)
            .child(reveal(&focus))
    }

    fn undo_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_deleting = self.face.pressed == Some(Pressed::Undo);

        Button::new("undo")
            .label("Undo")
            .accessibility_label("Undo, delete the last take")
            .track_focus(&self.undo_focus)
            .loading(is_deleting)
            .disabled(!is_deleting && !self.face.can_undo)
            .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)))
    }

    fn last_take(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let last = &self.face.last;
        let undo = self.face.has_undo.then(|| self.undo_button(cx));
        let length = last
            .length
            .clone()
            .map(|length| with_mark(length, last.is_warning, cx));

        part("last-take", "Last take", cx)
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .min_h(rems(2.0))
                    .child(heading("last-take", "Last take", cx))
                    .children(undo),
            )
            .child(caption(last.line.clone()))
            .children(length)
            .child(reveal(&[&self.undo_focus]))
    }

    /// The last take in the small layout.
    fn last_line(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let last = &self.face.last;
        let undo = self.face.has_undo.then(|| self.undo_button(cx));
        let text = with_mark(last.short.clone(), last.is_warning, cx);

        div()
            .id("last-take")
            .test_support()
            .role(Role::Group)
            .aria_label("Last take")
            .relative()
            .flex()
            .items_center()
            .w_full()
            .min_h(rems(2.0))
            .gap(GAP_LABEL)
            .child(div().flex_1().min_w_0().child(text))
            .children(undo)
            .child(reveal(&[&self.undo_focus]))
    }

    /// Goes under everything in the small layout, so that nothing moves when it comes.
    fn small_notice(&self, cx: &App) -> Option<AnyElement> {
        if let Some(notice) = &self.face.notice {
            return Some(notice_line(notice.mark, notice.short.clone(), cx).into_any_element());
        }

        let sentence = self.face.urgent_sentence(self.recorder.status())?;
        Some(caption(sentence.to_owned()).into_any_element())
    }

    fn full(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let under_keep = match &self.face.notice {
            Some(notice) => notice_line(notice.mark, notice.text.clone(), cx).into_any_element(),
            None => caption(KEEP_HELP)
                .text_color(cx.theme().muted_foreground)
                .into_any_element(),
        };

        column()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .py(GAP_LABEL)
                    .gap(GAP_PART)
                    .child(self.status(cx))
                    .child(caption(self.face.status.sentence.clone()).min_h(lines(4.0)))
                    .child(self.level.clone()),
            )
            .child(self.label_list(window, cx))
            .child(
                part("record-part", "Record", cx)
                    .gap(GAP_LABEL)
                    .child(self.record_button(cx))
                    .child(self.keep_buttons(cx))
                    .child(div().min_h(lines(2.0)).child(under_keep)),
            )
            .child(self.last_take(cx))
    }

    fn small(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let is_refused = self.face.is_refused;
        let sentence = is_refused.then(|| caption(self.face.status.sentence.clone()));

        column()
            .py(GAP_LABEL)
            .gap(GAP_LABEL)
            .child(self.status(cx))
            .child(self.level.clone())
            .children(sentence)
            .when(!is_refused, |this| {
                this.child(self.label_picker(window, cx))
            })
            .child(self.record_button(cx))
            .when(!is_refused, |this| this.child(self.keep_buttons(cx)))
            .child(self.last_line(cx))
            .children(self.small_notice(cx))
    }

    fn live_regions(&self) -> [LiveRegion; 3] {
        let result = self.face.result_spoken(self.recorder.last_is_new());
        let regions = [
            LiveRegion::new("status-spoken", self.status_spoken.clone()),
            LiveRegion::new("label-spoken", self.label_spoken.clone()),
            // A new name for every press, so the same result is heard again.
            LiveRegion::new(("result-spoken", self.face.presses), result),
        ];

        regions.map(|region| region.absolute().size_0().overflow_hidden())
    }

    /// Hears a press that a control or the title bar took. Any other click may be for a take.
    fn listen_to_the_mouse(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let on_down = page.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let is_on_the_title = event.position.y < component::TITLE_BAR_HEIGHT;
                    // Order matters: this runs after the controls, and those prevent the default.
                    if phase.bubble() && (window.default_prevented() || is_on_the_title) {
                        on_down
                            .update(cx, |this, cx| this.press(Press::MouseDown, cx))
                            .ok();
                    }
                });
                let on_up = page.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() {
                        on_up.update(cx, |this, cx| this.mouse_is_up(cx)).ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && event.pressed_button.is_none() {
                        page.update(cx, |this, cx| this.mouse_is_up(cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

impl Render for RecorderPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.layout {
            Layout::Full => self.full(window, cx),
            Layout::Small => self.small(window, cx),
        };
        let theme = cx.theme();

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_sm()
            .line_height(relative(LINE))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                this.key(&event.keystroke, window, cx);
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                // Alt+Tab leaves the window, and only its Alt reaches us.
                if event.modifiers.alt {
                    this.press(Press::Key, cx);
                }
            }))
            .child(self.listen_to_the_mouse(cx))
            .children(self.live_regions())
            .child(title_bar(window, cx))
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
                            .child(content)
                            .child(self.follow_focus.last()),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .mx_auto()
        .w(RECORDER_COLUMN)
}

/// A group under its hairline.
fn part(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> impl IntoElement + ParentElement + Styled + use<> {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(label)
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .py(GAP_LABEL)
        .border_t_1()
        .border_color(cx.theme().border)
}

fn caption(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .w_full()
        .text_xs()
        .line_height(relative(PROSE_LINE))
        .child(text!(id = text.clone(), text))
}

/// The height of so many lines of a caption. GPUI rounds a line up to whole pixels.
fn lines(count: f32) -> Rems {
    const CAPTION_LINE: f32 = 1.125;
    rems(CAPTION_LINE * count)
}

fn small_icon(mark: Mark, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (name, color) = match mark {
        Mark::Good => (IconName::CircleCheck, theme.success),
        Mark::Warning => (IconName::TriangleAlert, theme.warning),
        Mark::Failed => (IconName::CircleX, theme.danger),
        Mark::Info => (IconName::Info, theme.muted_foreground),
    };

    div()
        .flex_none()
        .child(Icon::new(name).size(DONE_ICON).text_color(color))
}

fn notice_line(mark: Mark, text: String, cx: &App) -> impl IntoElement + use<> {
    let text: SharedString = text.into();
    div()
        .id("notice")
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
        .flex()
        .items_start()
        .w_full()
        .gap(GAP_LABEL)
        .child(small_icon(mark, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .line_height(relative(PROSE_LINE))
                .child(Text::new_inaccessible(text)),
        )
}

fn with_mark(text: String, is_warning: bool, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_start()
        .w_full()
        .gap(GAP_LABEL)
        .when(is_warning, |this| this.child(small_icon(Mark::Warning, cx)))
        .child(caption(text).flex_1().min_w_0())
}

fn title_bar(window: &Window, cx: &App) -> impl IntoElement + use<> {
    let color = if window.is_window_active() {
        cx.theme().foreground
    } else {
        cx.theme().muted_foreground
    };
    // Kit draws all three buttons or none, and this window doesn't fill the screen.
    let has_own_buttons = cfg!(windows);

    TitleBar::new()
        .pl(PAGE_INSET)
        .window_controls(!has_own_buttons)
        .child(
            div()
                .text_xs()
                .text_color(color)
                .child(Text::new_inaccessible(WINDOW_TITLE.into())),
        )
        .when(has_own_buttons, |this| {
            this.child(
                div()
                    .flex()
                    .h_full()
                    .child(window_button(WindowControlArea::Min, cx))
                    .child(window_button(WindowControlArea::Close, cx)),
            )
        })
}

/// Looks like Kit's own. Windows does the click, as long as it knows the place.
fn window_button(area: WindowControlArea, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (name, icon, hover, active, color) = match area {
        WindowControlArea::Close => (
            "Close",
            IconName::WindowClose,
            theme.danger,
            theme.danger_active,
            theme.danger_foreground,
        ),
        _ => (
            "Minimize",
            IconName::WindowMinimize,
            theme.secondary_hover,
            theme.secondary_active,
            theme.secondary_foreground,
        ),
    };

    div()
        .id(name)
        .test_support()
        .role(Role::Button)
        .aria_label(name)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(component::TITLE_BAR_HEIGHT)
        .h_full()
        .hover(|this| this.bg(hover).text_color(color))
        .active(|this| this.bg(active).text_color(color))
        .window_control_area(area)
        // Without this the bar under it wins, and a click only drags the window.
        .occlude()
        .child(Icon::new(icon).small())
}
