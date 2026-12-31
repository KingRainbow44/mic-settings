use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mic_settings_dsp::ChainParams;

use crate::ui::page::Layout;
use crate::ui::section::section;
use crate::ui::slider_row::SliderRow;
use crate::ui::switch_row::SwitchRow;
use crate::ui::tokens::PROSE_LINE;
use crate::ui::view_model::ViewModel;

const PERCENT: f32 = 100.0;

struct RemoveSwitch {
    id: &'static str,
    label: &'static str,
    spoken_name: &'static str,
    help: &'static str,
    parameter: fn(&mut ChainParams) -> &mut bool,
}

const SWITCHES: [RemoveSwitch; 3] = [
    RemoveSwitch {
        id: "remove-keyboard",
        label: "Keyboard",
        spoken_name: "Remove keyboard",
        help: "Key presses",
        parameter: |params| &mut params.remove_keyboard,
    },
    RemoveSwitch {
        id: "remove-mouse",
        label: "Mouse",
        spoken_name: "Remove mouse",
        help: "Clicks and the scroll wheel",
        parameter: |params| &mut params.remove_mouse,
    },
    RemoveSwitch {
        id: "remove-hiss",
        label: "Hiss and fans",
        spoken_name: "Remove hiss and fans",
        help: "Steady noise in the background",
        parameter: |params| &mut params.remove_hiss,
    },
];

/// What is taken out of the sound, and how much of it.
pub struct Remove {
    view_model: Entity<ViewModel>,
    strength: Entity<SliderState>,
    _subscriptions: [Subscription; 2],
}

impl Remove {
    pub fn new(view_model: Entity<ViewModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let percent = percent(view_model.read(cx).model().params());
        let strength = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(PERCENT)
                .step(1.0)
                .default_value(percent)
        });
        let subscriptions = [
            cx.observe_in(&view_model, window, |this, _, window, cx| {
                this.move_slider(window, cx);
            }),
            cx.subscribe(&strength, |this, _, event, cx| {
                if let SliderEvent::Change(value) = event {
                    let strength = value.end() / PERCENT;
                    this.view_model.update(cx, |view_model, cx| {
                        view_model.change(|params| params.strength = strength, cx);
                    });
                }
            }),
        ];

        Self {
            view_model,
            strength,
            _subscriptions: subscriptions,
        }
    }

    /// A profile, a restore or a refused change can leave the slider at another place.
    fn move_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let percent = percent(self.view_model.read(cx).model().params());
        self.strength.update(cx, |strength, cx| {
            if strength.value().end() != percent {
                strength.set_value(percent, window, cx);
            }
        });
        cx.notify();
    }

    fn switch(&self, switch: &RemoveSwitch, cx: &App) -> SwitchRow {
        let model = self.view_model.read(cx).model();
        let controls = model.controls();
        let mut params = *model.params();
        let parameter = switch.parameter;
        let view_model = self.view_model.clone();

        SwitchRow::new(switch.id, switch.label, controls.help(switch.help))
            .spoken_name(switch.spoken_name)
            .on(*parameter(&mut params))
            .disabled(controls.are_disabled())
            .on_change(move |is_on, _, cx| {
                view_model.update(cx, |view_model, cx| {
                    view_model.change(|params| *parameter(params) = is_on, cx);
                });
            })
    }
}

impl Render for Remove {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let mut params = *model.params();
        let is_disabled = model.controls().are_disabled();
        let all_off = SWITCHES
            .iter()
            .all(|switch| !*(switch.parameter)(&mut params));
        let kept = if all_off {
            "All three are off, so the strength changes nothing."
        } else {
            "Your voice, dropped things, eating and drinking stay."
        };
        let value = format!("{}%", percent(&params));

        section("remove", "Remove", cx)
            // The fixed head draws this line, so it stays when we scroll.
            .when(Layout::of(window) == Layout::Regular, |this| {
                this.border_t_0()
            })
            .children(SWITCHES.iter().map(|switch| self.switch(switch, cx)))
            .child(
                SliderRow::new("Strength", "Strength in percent", &self.strength, value)
                    .disabled(is_disabled),
            )
            .child(div().line_height(relative(PROSE_LINE)).child(text!(kept)))
    }
}

fn percent(params: &ChainParams) -> f32 {
    (params.strength * PERCENT).round()
}
