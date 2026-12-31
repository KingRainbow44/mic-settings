use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::*;
use mic_settings_devices::DeviceId;

use crate::ui::closed_picker::keep_focus;
use crate::ui::model::Choice;
use crate::ui::reveal::reveal;
use crate::ui::tokens::GAP_LABEL;
use crate::ui::view_model::ViewModel;

type Microphones = SearchableVec<Entry>;

#[derive(Clone)]
struct Entry(Choice);

impl SearchableListItem for Entry {
    type Value = DeviceId;

    fn title(&self) -> SharedString {
        self.0.title.clone().into()
    }

    fn value(&self) -> &DeviceId {
        &self.0.id
    }
}

pub struct MicrophonePicker {
    view_model: Entity<ViewModel>,
    select: Entity<SelectState<Microphones>>,
    /// The closed picker. Its open list has a focus of its own.
    closed_focus: FocusHandle,
    shown: Vec<Choice>,
    chosen: Option<DeviceId>,
    _subscriptions: [Subscription; 2],
}

impl MicrophonePicker {
    pub fn new(view_model: Entity<ViewModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let nothing = Microphones::new(Vec::new());
        let select = cx.new(|cx| SelectState::new(nothing, None, window, cx));
        let subscriptions = [
            cx.observe_in(&view_model, window, |this, _, window, cx| {
                this.show_choices(window, cx);
            }),
            cx.subscribe(&select, |this, _, event, cx| {
                let SelectEvent::Confirm(picked) = event;
                if let Some(id) = picked {
                    let view_model = this.view_model.clone();
                    view_model.update(cx, |view_model, cx| view_model.pick_microphone(id, cx));
                }
            }),
        ];

        let mut picker = Self {
            view_model,
            closed_focus: select.focus_handle(cx),
            select,
            shown: Vec::new(),
            chosen: None,
            _subscriptions: subscriptions,
        };
        picker.show_choices(window, cx);

        picker
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.select.focus_handle(cx).focus(window, cx);
    }

    /// Has the picker the focus, with its list closed?
    pub fn is_closed_and_focused(&self, window: &Window) -> bool {
        self.closed_focus.is_focused(window)
    }

    /// An open list keeps its place unless something in it really changed.
    fn show_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let microphones = self.view_model.read(cx).model().microphones();
        let choices = microphones.choices();
        let chosen = microphones.chosen_id().cloned();
        cx.notify();
        if choices == self.shown && chosen == self.chosen {
            return;
        }

        self.select.update(cx, |select, cx| {
            if choices != self.shown {
                let entries: Vec<_> = choices.iter().cloned().map(Entry).collect();
                select.set_items(entries.into(), window, cx);
            }
            match &chosen {
                Some(id) => select.set_selected_value(id, window, cx),
                None => select.set_selected_index(None, window, cx),
            }
        });
        self.shown = choices;
        self.chosen = chosen;
    }
}

impl Render for MicrophonePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_disabled = self.shown.is_empty() || self.view_model.read(cx).model().setup_runs();
        let focus = self.select.focus_handle(cx);
        let picker = Select::new(&self.select)
            .id("microphone")
            .accessibility_label("Microphone")
            .placeholder("No microphone found")
            .disabled(is_disabled);

        div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .gap(GAP_LABEL)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(Text::new_inaccessible("Microphone".into())),
            )
            .child(keep_focus(
                "Microphone",
                picker,
                &focus,
                is_disabled,
                window,
            ))
            .child(reveal(&[&focus]))
    }
}
