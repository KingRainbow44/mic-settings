use gpui_kit::base::{Switch, SwitchThumb, SwitchTrack, spring};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, ThemeStyled as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::reveal::reveal;
use crate::ui::tokens::{
    BYPASS_ROW, GAP_PART, GAP_ROW, LARGE_TRACK_HEIGHT, LARGE_TRACK_WIDTH, ROW_MIN, TRACK_HEIGHT,
    TRACK_INSET, TRACK_WIDTH,
};

type ChangeHandler = Box<dyn Fn(bool, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowSize {
    Normal,
    Large,
}

/// A row that is one switch over its full width, with the track at the right.
#[derive(IntoElement)]
pub struct SwitchRow {
    id: ElementId,
    label: SharedString,
    spoken_name: Option<SharedString>,
    help: SharedString,
    help_is_warning: bool,
    size: RowSize,
    is_on: bool,
    is_disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ChangeHandler>,
}

impl SwitchRow {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        help: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            spoken_name: None,
            help: help.into(),
            help_is_warning: false,
            size: RowSize::Normal,
            is_on: false,
            is_disabled: false,
            focus_handle: None,
            on_change: None,
        }
    }

    /// For a label that is too short without the heading above it.
    pub fn spoken_name(mut self, name: impl Into<SharedString>) -> Self {
        self.spoken_name = Some(name.into());
        self
    }

    /// Puts the warning icon before the help line.
    pub fn warns(mut self, is_warning: bool) -> Self {
        self.help_is_warning = is_warning;
        self
    }

    /// The Bypass row is the only large one.
    pub fn large(mut self) -> Self {
        self.size = RowSize::Large;
        self
    }

    pub fn on(mut self, is_on: bool) -> Self {
        self.is_on = is_on;
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }

    /// For a switch that other code moves the focus to.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SwitchRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus_handle = self.focus_handle.clone().unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let shows_ring = focus_handle.is_focused(window) && window.last_input_was_keyboard();
        let track = self.track(shows_ring, window, cx);
        let (row_height, label_size, label_weight) = match self.size {
            RowSize::Normal => (ROW_MIN, rems(0.875), FontWeight::MEDIUM),
            RowSize::Large => (BYPASS_ROW, rems(1.0), FontWeight::SEMIBOLD),
        };
        let muted = cx.theme().muted_foreground;

        Switch::new(self.id)
            .accessibility_label(self.spoken_name.unwrap_or_else(|| self.label.clone()))
            .aria_description(self.help.clone())
            .checked(self.is_on)
            .disabled(self.is_disabled)
            .track_focus(&focus_handle)
            .when_some(self.on_change, |this, on_change| {
                this.on_change(move |is_on, _, window, cx| on_change(is_on, window, cx))
            })
            .relative()
            .flex()
            .items_center()
            .w_full()
            .min_h(row_height)
            .py(GAP_PART)
            .gap(GAP_ROW)
            .when(self.is_disabled, |this| this.text_color(muted))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(GAP_PART)
                    .child(
                        div()
                            .text_size(label_size)
                            .font_weight(label_weight)
                            .child(Text::new_inaccessible(self.label)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(GAP_PART)
                            .text_xs()
                            .text_color(muted)
                            .when(self.help_is_warning, |this| {
                                let warning = Icon::new(IconName::TriangleAlert);
                                this.child(warning.xsmall().text_color(cx.theme().warning))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Text::new_inaccessible(self.help)),
                            ),
                    ),
            )
            .child(track)
            .child(reveal(&[&focus_handle]))
    }
}

impl SwitchRow {
    /// Kit's own track and thumb, which its styled switch only draws next to its own label.
    fn track(
        &self,
        shows_ring: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let (width, height) = match self.size {
            RowSize::Normal => (TRACK_WIDTH, TRACK_HEIGHT),
            RowSize::Large => (LARGE_TRACK_WIDTH, LARGE_TRACK_HEIGHT),
        };
        let thumb_size = height - TRACK_INSET * 2.0;
        let thumb_target = if self.is_on { width - height } else { px(0.0) };
        let thumb_x = spring(
            (self.id.clone(), "thumb"),
            thumb_target,
            cx.theme()
                .motion_tokens()
                .spring_move
                .with_travel(!self.is_disabled),
            window,
            cx,
        );

        let tokens = &cx.theme().tokens;
        let color: Background = if self.is_on {
            tokens.primary.into()
        } else {
            tokens.switch.into()
        };
        let thumb_color: Background = tokens.switch_thumb.into();
        let color = if self.is_disabled {
            color.opacity(0.5)
        } else {
            color
        };

        SwitchTrack::new((self.id.clone(), "track"))
            .checked(self.is_on)
            .disabled(self.is_disabled)
            .flex()
            .flex_none()
            .items_center()
            .w(width)
            .h(height)
            .rounded(height)
            // The focus ring needs a border to colour, which is half of the inset.
            .border_1()
            .border_color(cx.theme().transparent)
            .p(TRACK_INSET - px(1.0))
            .bg(color)
            .when(shows_ring, |this| this.focus_ring_style(window, cx))
            .child(
                SwitchThumb::new(self.is_on)
                    .rounded(height)
                    .size(thumb_size)
                    .left(thumb_x)
                    .bg(thumb_color),
            )
    }
}
