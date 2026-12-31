use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::ui::tokens::{GAP_LABEL, SECTION_BOTTOM, SECTION_TOP};

/// A group under its hairline. The label is its heading and its spoken name.
pub fn section(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> impl ParentElement + Styled + IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(label)
        .flex()
        .flex_col()
        .w_full()
        .pt(SECTION_TOP)
        .pb(SECTION_BOTTOM)
        .border_t_1()
        .border_color(cx.theme().border)
        .child(heading(id, label, cx))
}

/// The label above the rows. A reader jumps from one to the next.
pub fn heading(section: &'static str, label: &'static str, cx: &App) -> impl IntoElement + use<> {
    div()
        .id((ElementId::from(section), "heading"))
        .test_support()
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(label)
        .mb(GAP_LABEL)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(Text::new_inaccessible(label.into()))
}
