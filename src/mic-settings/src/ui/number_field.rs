use gpui_kit::base::{InputBase, NumberInput};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::reveal::reveal;

/// As wide as in Kit's input, so the number stays in place when the field closes.
const TEXT_INSET: Pixels = px(10.0);

/// Kit's number input in Kit's frame. Its own styled one leaves the focused text without a name.
#[derive(IntoElement)]
pub struct NumberField {
    spoken_name: SharedString,
    input: Entity<InputState>,
    is_disabled: bool,
}

impl NumberField {
    pub fn new(spoken_name: impl Into<SharedString>, input: &Entity<InputState>) -> Self {
        Self {
            spoken_name: spoken_name.into(),
            input: input.clone(),
            is_disabled: false,
        }
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }
}

impl RenderOnce for NumberField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus_handle = self.input.focus_handle(cx);
        let is_focused = focus_handle.is_focused(window) && !self.is_disabled;
        let text = if self.is_disabled {
            closed_text(self.spoken_name.clone(), &self.input, cx).into_any_element()
        } else {
            Input::new(&self.input)
                .aria_label(self.spoken_name.clone())
                .appearance(false)
                .h_full()
                .text_align(TextAlign::Right)
                .into_any_element()
        };
        let theme = cx.theme();

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_8()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.input)
            .bg(theme.input_background())
            .font_family(theme.mono_font_family.clone())
            .when(self.is_disabled, |this| this.opacity(0.5))
            .child(
                NumberInput::new(&self.input)
                    .stepper(false)
                    .accessibility_label(self.spoken_name)
                    .disabled(self.is_disabled)
                    .size_full()
                    .input(text),
            )
            .child(reveal(&[&focus_handle]))
            .when(is_focused, |this| {
                let ring = cx.theme().ring;
                this.border_color(ring).focus_ring_style(window, cx)
            })
    }
}

/// Kit's own input stays in the Tab order while it is disabled.
fn closed_text(
    spoken_name: SharedString,
    input: &Entity<InputState>,
    cx: &App,
) -> impl IntoElement + use<> {
    let number = input.read(cx).value();

    InputBase::new(("closed-number", input.entity_id()))
        .accessibility_label(spoken_name)
        .aria_value(number.clone())
        .disabled(true)
        // A focus it already has stays until the next Tab.
        .track_focus(&input.focus_handle(cx).tab_stop(false))
        .capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_end()
        .size_full()
        .px(TEXT_INSET)
        .child(Text::new_inaccessible(number))
}
