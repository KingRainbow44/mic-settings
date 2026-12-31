use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Keeps the focus on a picker that closed under it. Kit's lets go, and then Tab is dead.
pub fn keep_focus(
    name: &'static str,
    picker: impl IntoElement,
    focus: &FocusHandle,
    is_disabled: bool,
    window: &Window,
) -> impl IntoElement {
    let keeps_it = is_disabled && focus.is_focused(window);
    let focus = focus.clone().tab_index(0).tab_stop(false);

    div()
        .id((ElementId::from(name), "frame"))
        .test_support()
        .when(keeps_it, |this| {
            this.role(Role::Group).aria_label(name).track_focus(&focus)
        })
        .child(picker)
}
