use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::*;

use crate::ui::model::{NameCheck, ProfileName};
use crate::ui::theme::main_button;
use crate::ui::tokens::{DIALOG_WIDTH, GAP_LABEL, PROSE_LINE};
use crate::ui::view_model::ViewModel;

/// Opens the dialog that keeps the current sound as a profile.
pub fn ask_for_name(view_model: &Entity<ViewModel>, window: &mut Window, cx: &mut App) {
    // Someone may have copied a profile into the folder since we last looked.
    view_model.update(cx, |view_model, cx| view_model.list_profiles(cx));
    let current = match view_model.read(cx).model().profiles().current() {
        ProfileName::User(name) => name.clone(),
        ProfileName::BuiltIn => String::new(),
    };
    let name = cx.new(|cx| InputState::new(window, cx).default_value(current));
    let field = name.clone();
    let view_model = view_model.clone();
    let width = DIALOG_WIDTH.to_pixels(window.rem_size());

    window.open_dialog(cx, move |dialog, window, cx| {
        let check = check(&view_model, &name, cx);
        let save = {
            let (view_model, name) = (view_model.clone(), name.clone());
            move |cx: &mut App| save(&view_model, &name, cx)
        };
        dialog
            .title("Save profile")
            .width(width)
            .bg(cx.theme().popover)
            .close_button(false)
            .child(fields(&name, &check, cx))
            .footer(buttons(&check, save.clone(), window))
            .on_ok(move |_, _, cx| save(cx))
    });
    field.update(cx, |field, cx| {
        field.focus(window, cx);
        field.select_all(window, cx);
    });
}

fn check(view_model: &Entity<ViewModel>, name: &Entity<InputState>, cx: &App) -> NameCheck {
    let typed = name.read(cx).value();
    view_model.read(cx).model().profiles().check_name(&typed)
}

/// Returns whether the dialog is done.
fn save(view_model: &Entity<ViewModel>, name: &Entity<InputState>, cx: &mut App) -> bool {
    let check = check(view_model, name, cx);
    let Some(name) = check.name() else {
        return false;
    };

    view_model.update(cx, |view_model, cx| {
        view_model.save_profile(name.to_owned(), cx);
    });

    true
}

fn fields(name: &Entity<InputState>, check: &NameCheck, cx: &App) -> impl IntoElement + use<> {
    let help = SharedString::from(check.help());

    div()
        .flex()
        .flex_col()
        .gap(GAP_LABEL)
        .text_sm()
        .child(Text::new_inaccessible("Name".into()))
        .child(Input::new(name).aria_label("Name"))
        .child(
            div()
                .id("profile-name-help")
                .test_support()
                .role(Role::Status)
                .aria_label(help.clone())
                .text_xs()
                .line_height(relative(PROSE_LINE))
                .text_color(cx.theme().muted_foreground)
                .child(Text::new_inaccessible(help)),
        )
}

fn buttons<F: Fn(&mut App) -> bool + 'static>(
    check: &NameCheck,
    save: F,
    window: &Window,
) -> impl IntoElement + use<F> {
    DialogFooter::new()
        .child(
            Button::new("cancel")
                .label("Cancel")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(
            Button::new("save")
                .label(check.button())
                .with_variant(main_button(window))
                .disabled(check.name().is_none())
                .on_click(move |_, window, cx| {
                    if save(cx) {
                        window.close_dialog(cx);
                    }
                }),
        )
}
