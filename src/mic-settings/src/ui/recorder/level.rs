use std::time::Instant;

use gpui_kit::*;

use crate::ui::levels::{bar, number};
use crate::ui::model::{InputLevel, LevelMeters, LevelRow};
use crate::ui::recorder::model::HeardLevel;
use crate::ui::tokens::{GAP_ROW, LEVEL_ROW, VALUE_COL};

/// How loud the microphone is. Redraws alone, because it moves all the time.
#[derive(Default)]
pub struct LevelLine {
    meters: LevelMeters,
}

impl LevelLine {
    /// Gives nothing to `heard` while no microphone is open.
    pub fn see(&mut self, heard: Option<HeardLevel>, now: Instant, cx: &mut Context<Self>) {
        // Between two packets there is nothing new, and that is no silence.
        if heard.is_some_and(|heard| heard.is_empty()) {
            return;
        }

        let sound = heard.map(|heard| InputLevel {
            // The terminal warns a little below full scale, and so do we.
            peak_linear: if heard.level.clipped_samples > 0 {
                heard.level.peak_linear.max(1.0)
            } else {
                heard.level.peak_linear
            },
            rms_linear: heard.rms_linear(),
        });
        if self.meters.see_input(sound, !cx.reduce_motion(), now) {
            cx.notify();
        }
    }
}

impl Render for LevelLine {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.meters.shown();

        div()
            .id("level")
            .test_support()
            .role(Role::Meter)
            .aria_label("Level")
            .aria_value(shown.spoken(LevelRow::Input).to_owned())
            .flex()
            .items_center()
            .w_full()
            .h(LEVEL_ROW)
            .gap(GAP_ROW)
            .children(shown.bar(LevelRow::Input).map(|shown| bar(shown, cx)))
            .child(
                number(shown.text(LevelRow::Input), cx)
                    .flex_none()
                    .w(VALUE_COL),
            )
    }
}
