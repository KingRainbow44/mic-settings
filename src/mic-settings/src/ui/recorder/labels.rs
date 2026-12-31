use std::rc::Rc;

use gpui_kit::base::{Radio, RadioGroup};
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, ThemeStyled as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::recorder::words::LabelWords;
use crate::ui::tokens::{DONE_ICON, GAP_LABEL, LABEL_ROW, MINUTES_COL, TAKES_COL};

type ChooseHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

const INDICATOR: Rems = rems(1.0);
const INDICATOR_CHECK: Rems = rems(0.75);

/// The heads of the columns, on the same lanes as the rows.
pub fn heads(heading: impl IntoElement, cx: &App) -> impl IntoElement {
    let head = |name: &'static str, width: Rems| {
        div()
            .w(width)
            .flex_none()
            .text_right()
            .child(Text::new_inaccessible(name.into()))
    };

    div()
        .flex()
        .w_full()
        .gap(GAP_LABEL)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(div().flex_1().child(heading))
        .child(head("Minutes", MINUTES_COL))
        .child(head("Takes", TAKES_COL))
        .child(div().flex_none().w(DONE_ICON))
}

/// The six labels. The page keeps their focus, because it also moves it.
pub fn list(
    labels: &[LabelWords],
    chosen: usize,
    is_disabled: bool,
    focus: &[FocusHandle],
    on_choose: impl Fn(usize, &mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let on_choose: ChooseHandler = Rc::new(on_choose);
    let rows = labels.iter().zip(focus).enumerate().map(|(index, row)| {
        let (words, focus) = row;
        let is_chosen = index == chosen;
        let shows_ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let on_choose = Rc::clone(&on_choose);

        Radio::new(("label", index))
            .set_position(index + 1, labels.len())
            .accessibility_label(words.spoken.clone())
            .checked(is_chosen)
            .disabled(is_disabled)
            .track_focus(focus)
            .on_change(move |_, _, window, cx| on_choose(index, window, cx))
            .flex()
            .items_center()
            .w_full()
            .h(LABEL_ROW)
            .gap(GAP_LABEL)
            .rounded(cx.theme().radius)
            .when(is_disabled, |this| {
                this.text_color(cx.theme().muted_foreground)
            })
            .when(shows_ring, |this| this.focus_ring_style(window, cx))
            .child(indicator(is_chosen, is_disabled, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Text::new_inaccessible(words.name.into())),
            )
            .child(figure(&words.minutes, MINUTES_COL, cx))
            .child(figure(&words.takes, TAKES_COL, cx))
            .child(
                div()
                    .flex_none()
                    .size(DONE_ICON)
                    .when(words.is_done, |this| {
                        let check = Icon::new(IconName::CircleCheck).size(DONE_ICON);
                        this.child(check.text_color(cx.theme().success))
                    }),
            )
    });

    RadioGroup::new("labels")
        .aria_label("Label")
        .flex()
        .flex_col()
        .w_full()
        .children(rows)
}

/// Kit's own radio looks like this, but it keeps its focus to itself.
fn indicator(is_chosen: bool, is_disabled: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (edge, fill) = if is_chosen {
        (theme.primary, theme.primary)
    } else {
        (theme.muted_foreground, theme.input_background())
    };

    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(INDICATOR)
        .rounded_full_style(cx)
        .border_1()
        .border_color(edge)
        .bg(fill)
        .when(is_disabled, |this| this.opacity(0.5))
        .when(is_chosen, |this| {
            let check = Icon::new(IconName::Check).size(INDICATOR_CHECK);
            this.child(check.text_color(theme.primary_foreground))
        })
}

fn figure(text: &str, width: Rems, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .w(width)
        .text_right()
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .child(Text::new_inaccessible(text.to_owned().into()))
}

/// One label in the picker of the small layout.
#[derive(Clone, PartialEq)]
pub struct LabelEntry {
    pub index: usize,
    pub text: SharedString,
}

impl SearchableListItem for LabelEntry {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.text.clone()
    }

    fn value(&self) -> &usize {
        &self.index
    }
}
