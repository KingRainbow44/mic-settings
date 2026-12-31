use gpui_kit::*;

use crate::ui::model::Mark;
use crate::ui::status_line::icon;
use crate::ui::tokens::{GAP_ROW, PROSE_LINE};

/// A sentence with its icon, for something that went wrong right here.
pub fn notice(
    id: &'static str,
    mark: Mark,
    sentence: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(sentence.clone())
        .flex()
        .items_start()
        .w_full()
        .gap(GAP_ROW)
        .child(icon(mark, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_height(relative(PROSE_LINE))
                .child(Text::new_inaccessible(sentence)),
        )
}
