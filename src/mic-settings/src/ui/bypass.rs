use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::ui::switch_row::SwitchRow;
use crate::ui::view_model::ViewModel;

const HELP: &str = "Apps get the plain microphone while this is on.";

/// The one large switch: the whole effect on or off.
pub struct Bypass {
    view_model: Entity<ViewModel>,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl Bypass {
    pub fn new(view_model: Entity<ViewModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&view_model, |_, _, cx| cx.notify());

        Self {
            view_model,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }
}

impl Focusable for Bypass {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Bypass {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let controls = model.controls();
        let view_model = self.view_model.clone();

        div()
            .w_full()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                SwitchRow::new("bypass", "Bypass", controls.help(HELP))
                    .large()
                    .on(model.params().bypass)
                    .disabled(controls.are_disabled())
                    .track_focus(&self.focus_handle)
                    .on_change(move |is_on, _, cx| {
                        view_model.update(cx, |view_model, cx| {
                            view_model.change(|params| params.bypass = is_on, cx);
                        });
                    }),
            )
    }
}
