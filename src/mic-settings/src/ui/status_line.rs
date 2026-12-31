use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::model::{Mark, Status, StatusAction, StatusWords};
use crate::ui::reveal::reveal;
use crate::ui::tokens::{COPIED, GAP_LABEL, GAP_PART, GAP_ROW, LINE, PROSE_LINE, STATUS_ICON};
use crate::ui::view_model::ViewModel;

/// Says in words whether apps get the cleaned microphone, and what to do when they don't.
pub struct StatusLine {
    view_model: Entity<ViewModel>,
    status: Status,
    /// Changes only when a reader should hear it.
    spoken: SharedString,
    button_focus: FocusHandle,
    /// Runs while the button reads "Copied".
    copied: Option<Task<()>>,
    _subscription: Subscription,
}

impl StatusLine {
    pub fn new(view_model: Entity<ViewModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&view_model, |this, _, cx| this.follow_status(cx));
        let status = view_model.read(cx).model().status().clone();

        Self {
            view_model,
            status,
            spoken: SharedString::default(),
            button_focus: cx.focus_handle(),
            copied: None,
            _subscription: subscription,
        }
    }

    /// Did the button go away while it had the focus?
    pub fn lost_focus(&self, window: &Window, cx: &App) -> bool {
        let words = self.view_model.read(cx).model().status_words();
        words.action.is_none() && self.button_focus.is_focused(window)
    }

    pub fn spoken(&self) -> SharedString {
        self.spoken.clone()
    }

    fn follow_status(&mut self, cx: &mut Context<Self>) {
        let model = self.view_model.read(cx).model();
        let status = model.status().clone();
        if status != self.status {
            if !self.status.is_quiet_change(&status) {
                let words = model.status_words();
                self.spoken = format!("{}. {}", words.title, words.sentence).into();
            }
            self.status = status;
            self.copied = None;
        }
        cx.notify();
    }

    fn press(&mut self, action: StatusAction, cx: &mut Context<Self>) {
        self.view_model
            .update(cx, |view_model, cx| view_model.act(action, cx));
        if matches!(action, StatusAction::Copy(_)) {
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
    }

    fn button(
        &self,
        action: StatusAction,
        is_busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = match self.copied {
            Some(_) => "Copied",
            None => action.label(),
        };

        Button::new("status-action")
            .label(label)
            .accessibility_label(action.spoken_name())
            .track_focus(&self.button_focus)
            .loading(is_busy)
            .on_click(cx.listener(move |this, _, _, cx| this.press(action, cx)))
    }
}

impl Render for StatusLine {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let words = self.view_model.read(cx).model().status_words();
        let command = words.command();
        let button = words.action.map(|action| {
            let button = self.button(action, words.is_busy, cx);
            div().flex().mt(GAP_LABEL).child(button)
        });
        let mono = cx.theme().mono_font_family.clone();

        div()
            .relative()
            .flex()
            .items_start()
            .w_full()
            .gap(GAP_ROW)
            .py(GAP_ROW)
            .child(icon(words.mark, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(text(&words))
                    .when_some(command, |this, command| {
                        this.child(
                            div()
                                .mt(GAP_PART)
                                .text_xs()
                                .font_family(mono)
                                .child(text!(command)),
                        )
                    })
                    .children(button),
            )
            .child(reveal(&[&self.button_focus]))
    }
}

pub fn icon(mark: Mark, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (name, color) = match mark {
        Mark::Good => (IconName::CircleCheck, theme.success),
        Mark::Warning => (IconName::TriangleAlert, theme.warning),
        Mark::Failed => (IconName::CircleX, theme.danger),
        Mark::Info => (IconName::Info, theme.muted_foreground),
    };

    // Moves the icon onto the first line of the title.
    div()
        .flex_none()
        .mt_0p5()
        .child(Icon::new(name).size(STATUS_ICON).text_color(color))
}

fn text(words: &StatusWords) -> impl IntoElement + use<> {
    div()
        .id("status")
        .test_support()
        .role(Role::Status)
        .aria_label(words.title)
        .flex()
        .flex_col()
        .gap(GAP_PART)
        .child(
            div()
                .text_xl()
                .line_height(relative(LINE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(Text::new_inaccessible(words.title.into())),
        )
        .child(
            div()
                .line_height(relative(PROSE_LINE))
                .child(text!(words.sentence.clone())),
        )
}
