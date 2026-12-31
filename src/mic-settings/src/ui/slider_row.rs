use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::reveal::reveal;
use crate::ui::tokens::{GAP_ROW, LABEL_COL, VALUE_COL, VALUE_ROW};

/// A label, a slider and its value as text.
#[derive(IntoElement)]
pub struct SliderRow {
    label: SharedString,
    spoken_name: SharedString,
    slider: Entity<SliderState>,
    value: SharedString,
    is_disabled: bool,
}

impl SliderRow {
    /// The spoken name has the unit in words, because a slider only reports its number.
    pub fn new(
        label: impl Into<SharedString>,
        spoken_name: impl Into<SharedString>,
        slider: &Entity<SliderState>,
        value: impl Into<SharedString>,
    ) -> Self {
        Self {
            label: label.into(),
            spoken_name: spoken_name.into(),
            slider: slider.clone(),
            value: value.into(),
            is_disabled: false,
        }
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }
}

impl RenderOnce for SliderRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Kit keeps the focus handle of a slider to itself, so we ask one around it.
        let around_slider = window
            .use_keyed_state(("around-slider", self.slider.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let muted = cx.theme().muted_foreground;

        div()
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(VALUE_ROW)
            .gap(GAP_ROW)
            .when(self.is_disabled, |this| this.text_color(muted))
            .child(
                div()
                    .flex_none()
                    .w(LABEL_COL)
                    .child(Text::new_inaccessible(self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    // A press on a disabled slider would give the focus to nothing visible.
                    .when(!self.is_disabled, |this| this.track_focus(&around_slider))
                    .child(
                        Slider::new(&self.slider)
                            .accessibility_label(self.spoken_name)
                            .disabled(self.is_disabled)
                            .bg(cx.theme().foreground),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(VALUE_COL)
                    .text_right()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(Text::new_inaccessible(self.value)),
            )
            .child(reveal(&[&around_slider]))
    }
}
