use gpui_kit::component::button::Button;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::*;

use crate::ui::closed_picker::keep_focus;
use crate::ui::model::{Mark, ProfileChoice, ProfileName};
use crate::ui::notice::notice;
use crate::ui::reveal::reveal;
use crate::ui::save_profile::ask_for_name;
use crate::ui::theme::main_button;
use crate::ui::tokens::{DIALOG_WIDTH, GAP_PART, GAP_ROW, LABEL_COL};
use crate::ui::view_model::ViewModel;

type Choices = SearchableVec<Entry>;

#[derive(Clone)]
struct Entry(ProfileChoice);

impl SearchableListItem for Entry {
    type Value = ProfileName;

    fn title(&self) -> SharedString {
        self.0.title.clone().into()
    }

    fn value(&self) -> &ProfileName {
        &self.0.name
    }
}

/// The profile in use, and the button that keeps the current sound as a new one.
pub struct ProfilePicker {
    view_model: Entity<ViewModel>,
    select: Entity<SelectState<Choices>>,
    shown: Vec<ProfileChoice>,
    save_focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl ProfilePicker {
    pub fn new(view_model: Entity<ViewModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let nothing = Choices::new(Vec::new());
        let select = cx.new(|cx| SelectState::new(nothing, None, window, cx));
        let subscriptions = [
            cx.observe_in(&view_model, window, |this, _, window, cx| {
                this.show_choices(window, cx);
            }),
            cx.subscribe_in(&select, window, |this, _, event, window, cx| {
                let SelectEvent::Confirm(picked) = event;
                if let Some(name) = picked {
                    this.pick(name.clone(), window, cx);
                }
            }),
        ];

        let mut picker = Self {
            view_model,
            select,
            shown: Vec::new(),
            save_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        picker.show_choices(window, cx);

        picker
    }

    fn show_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.view_model.read(cx).model();
        let choices = model.profiles().choices(model.params());
        // An open list keeps its place unless something in it really changed.
        if choices != self.shown {
            let entries: Vec<_> = choices.iter().cloned().map(Entry).collect();
            self.select.update(cx, |select, cx| {
                select.set_items(entries.into(), window, cx)
            });
            self.shown = choices;
        }
        self.select_current(window, cx);
        cx.notify();
    }

    fn select_current(&self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current(cx);
        self.select.update(cx, |select, cx| {
            if select.selected_value() != Some(&current) {
                select.set_selected_value(&current, window, cx);
            }
        });
    }

    fn current(&self, cx: &App) -> ProfileName {
        let model = self.view_model.read(cx).model();
        model.profiles().current().clone()
    }

    fn pick(&mut self, name: ProfileName, window: &mut Window, cx: &mut Context<Self>) {
        // Until the file is read, or when the user cancels, the old one stays in use.
        self.select_current(window, cx);

        let model = self.view_model.read(cx).model();
        if model.profiles().is_changed(model.params()) {
            self.ask_before_loading(name, window, cx);
        } else {
            self.view_model
                .update(cx, |view_model, cx| view_model.load_profile(name, cx));
        }
    }

    fn ask_before_loading(&self, name: ProfileName, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Load “{}”?", name.as_str());
        let body = format!(
            "Your changes to “{}” are not saved as a profile and will be lost.",
            self.current(cx).as_str()
        );
        let width = DIALOG_WIDTH.to_pixels(window.rem_size());
        let view_model = self.view_model.clone();

        window.open_alert_dialog(cx, move |question, window, cx| {
            let (view_model, name) = (view_model.clone(), name.clone());
            question
                .title(title.clone())
                .description(body.clone())
                .confirm()
                .cancel_text("Cancel")
                .ok_text("Load")
                .ok_variant(main_button(window))
                .width(width)
                .bg(cx.theme().popover)
                .on_ok(move |_, _, cx| {
                    let name = name.clone();
                    view_model.update(cx, |view_model, cx| view_model.load_profile(name, cx));
                    true
                })
        });
    }
}

impl Render for ProfilePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let is_disabled = model.controls().are_disabled();
        let help = model
            .controls()
            .help("A profile holds everything under Remove and Tone.");
        let failure = model.profiles().notice().map(|sentence| {
            notice(
                "profile-notice",
                Mark::Failed,
                sentence.to_owned().into(),
                cx,
            )
        });
        let view_model = self.view_model.clone();
        let focus = self.select.focus_handle(cx);
        let picker = Select::new(&self.select)
            .id("profile")
            .accessibility_label("Profile")
            .disabled(is_disabled);

        div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .gap(GAP_PART)
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap(GAP_ROW)
                    .child(
                        div()
                            .flex_none()
                            .w(LABEL_COL)
                            .child(Text::new_inaccessible("Profile".into())),
                    )
                    .child(div().flex_1().min_w_0().child(keep_focus(
                        "Profile",
                        picker,
                        &focus,
                        is_disabled,
                        window,
                    )))
                    .child(
                        Button::new("save-profile")
                            .label("Save as…")
                            .accessibility_label("Save as, profile")
                            .track_focus(&self.save_focus)
                            .disabled(is_disabled)
                            .on_click(move |_, window, cx| ask_for_name(&view_model, window, cx)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text!(help)),
            )
            .children(failure)
            .child(reveal(&[&focus, &self.save_focus]))
    }
}
