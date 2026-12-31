use gpui_kit::component::slider::{SliderEvent, SliderState, ValueMapping};
use gpui_kit::*;

use crate::ui::model::Dial;
use crate::ui::slider_row::SliderRow;
use crate::ui::view_model::ViewModel;

/// A slider row over one parameter of the tone.
pub struct DialRow {
    dial: &'static Dial,
    view_model: Entity<ViewModel>,
    slider: Entity<SliderState>,
    _subscriptions: [Subscription; 2],
}

impl DialRow {
    pub fn new(
        dial: &'static Dial,
        view_model: Entity<ViewModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let value = dial.value(view_model.read(cx).model().params());
        let mapping = if dial.is_logarithmic {
            ValueMapping::Logarithmic
        } else {
            ValueMapping::Linear
        };
        let slider = cx.new(|_| {
            SliderState::new()
                .max(*dial.range.end())
                .min(*dial.range.start())
                .step(dial.step)
                .mapping(mapping)
                .default_value(value)
        });
        let subscriptions = [
            cx.observe_in(&view_model, window, |this, _, window, cx| {
                this.move_slider(window, cx);
            }),
            cx.subscribe(&slider, |this, _, event, cx| {
                if let SliderEvent::Change(value) = event {
                    let (dial, value) = (this.dial, value.end());
                    this.view_model.update(cx, |view_model, cx| {
                        view_model.change(|params| dial.set(params, value), cx);
                    });
                }
            }),
        ];

        Self {
            dial,
            view_model,
            slider,
            _subscriptions: subscriptions,
        }
    }

    /// A profile, a restore or a refused change can leave the slider at another place.
    fn move_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut params = *self.view_model.read(cx).model().params();
        let value = self.dial.value(&params);
        // The slider's own number can be off by the rounding of its steps.
        self.dial
            .set(&mut params, self.slider.read(cx).value().end());
        if self.dial.value(&params) != value {
            self.slider
                .update(cx, |slider, cx| slider.set_value(value, window, cx));
        }
        cx.notify();
    }
}

impl Render for DialRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let Dial { label, spoken_name, .. } = *self.dial;

        SliderRow::new(
            label,
            spoken_name,
            &self.slider,
            self.dial.text(model.params()),
        )
        .disabled(model.controls().are_disabled())
    }
}
