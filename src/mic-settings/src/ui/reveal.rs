use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::*;

use crate::ui::tokens::GAP_LABEL;

/// Goes into a control or its row. While one of `controls` has the focus, it asks for room for it.
pub fn reveal(controls: &[&FocusHandle]) -> impl IntoElement + use<> {
    layer(controls, |place, window| {
        window.request_autoscroll(with_gap(place, window));
    })
}

/// Goes into a section that is shown as a whole. One that is higher than the page asks for nothing.
pub fn reveal_section(controls: &[&FocusHandle], page: &ScrollHandle) -> impl IntoElement + use<> {
    let page = page.clone();
    layer(controls, move |place, window| {
        let section = with_gap(place, window);
        if fits(section, &page) {
            window.request_autoscroll(section);
        }
    })
}

/// Goes into a text under a control, and asks for room for both of them.
pub fn reveal_with_focus(page: &ScrollHandle) -> impl IntoElement + use<> {
    let page = page.clone();
    asking(move |place, window, _| {
        if let Some(control) = window.take_autoscroll() {
            let both = control.union(&with_gap(place, window));
            window.request_autoscroll(if fits(both, &page) { both } else { control });
        }
    })
}

/// Goes into something that just appeared, and scrolls to it the first time it's drawn.
pub fn reveal_once(is_new: &Rc<Cell<bool>>, page: &ScrollHandle) -> impl IntoElement + use<> {
    let (is_new, page) = (Rc::clone(is_new), page.clone());
    canvas(
        move |place, window, cx| {
            if is_new.take() {
                scroll_to(with_gap(place, window), page, window, cx);
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

fn layer(
    controls: &[&FocusHandle],
    ask: impl Fn(Bounds<Pixels>, &mut Window) + 'static,
) -> Canvas<()> {
    let controls: Vec<_> = controls.iter().map(|&control| control.clone()).collect();
    asking(move |place, window, cx| {
        let has_focus = |control: &FocusHandle| control.contains_focused(window, cx);
        if controls.iter().any(has_focus) {
            ask(place, window);
        }
    })
}

/// Covers its parent. The last one that asks in a frame wins, so a section beats its rows.
fn asking(ask: impl Fn(Bounds<Pixels>, &mut Window, &App) + 'static) -> Canvas<()> {
    canvas(
        move |place, window, cx| ask(place, window, cx),
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

fn with_gap(place: Bounds<Pixels>, window: &Window) -> Bounds<Pixels> {
    let gap = GAP_LABEL.to_pixels(window.rem_size());
    place.extend(Edges { top: gap, bottom: gap, ..Edges::default() })
}

fn fits(place: Bounds<Pixels>, page: &ScrollHandle) -> bool {
    place.size.height <= page.bounds().size.height
}

/// Scrolls the page to what asked for room.
pub struct FollowFocus {
    page: ScrollHandle,
    /// Whom we last made room for, and how much. The user may scroll away from it after that.
    shown: Rc<RefCell<Option<(WeakFocusHandle, Pixels)>>>,
}

impl FollowFocus {
    pub fn new(page: ScrollHandle) -> Self {
        Self { page, shown: Rc::default() }
    }

    /// Goes before everything on the page, and drops what the fixed head asked for.
    pub fn first(&self) -> impl IntoElement + use<> {
        asking(|_, window, _| {
            window.take_autoscroll();
        })
    }

    /// Goes after everything on the page.
    pub fn last(&self) -> impl IntoElement + use<> {
        let (page, shown) = (self.page.clone(), Rc::clone(&self.shown));
        canvas(
            move |_, window, cx| {
                let asked = window.take_autoscroll();
                // A page that moves under the mouse would lose the click.
                let wanted = asked.filter(|_| window.last_input_was_keyboard());
                let focused = window.focused(cx).map(|focused| focused.downgrade());
                let next = focused.zip(wanted.map(|wanted| wanted.size.height));
                if shown.replace(next.clone()) != next
                    && let Some(wanted) = wanted
                {
                    scroll_to(wanted, page, window, cx);
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0()
    }
}

fn scroll_to(wanted: Bounds<Pixels>, page: ScrollHandle, window: &Window, cx: &mut App) {
    let view = page.bounds();
    let above = view.top() - wanted.top();
    let below = wanted.bottom() - view.bottom();
    let shift = if above > px(0.0) {
        above
    } else if below > px(0.0) {
        -below
    } else {
        return;
    };

    // Kit may scroll to the control before this runs, so we don't add to what it did.
    let offset = page.offset() + point(px(0.0), shift);
    window.defer(cx, move |window, _| {
        page.set_offset(offset);
        window.refresh();
    });
}
