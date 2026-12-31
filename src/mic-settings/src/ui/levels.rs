use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::model::{Bar, LevelMeters, LevelRow, LevelText};
use crate::ui::page::Layout;
use crate::ui::section::heading;
use crate::ui::tokens::{
    GAP_GROUP, GAP_LABEL, GAP_PART, GAP_ROW, LABEL_COL, LEVEL_ROW, METER_EDGE, METER_HEIGHT,
    PEAK_MARK, SECTION_TOP, SHORT_LABEL_COL, VALUE_COL,
};
use crate::ui::view_model::{Looked, ViewModel};

/// What the sound does right now. It stays in place while the page scrolls.
pub struct Levels {
    view_model: Entity<ViewModel>,
    meters: LevelMeters,
    _subscriptions: [Subscription; 2],
}

impl Levels {
    pub fn new(view_model: Entity<ViewModel>, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.subscribe(&view_model, |this, _, _: &Looked, cx| this.look(cx)),
            cx.observe(&view_model, |this, _, cx| this.look(cx)),
        ];
        let mut levels = Self {
            view_model,
            meters: LevelMeters::default(),
            _subscriptions: subscriptions,
        };
        levels.look(cx);

        levels
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let (now, moves) = (cx.background_executor().now(), !cx.reduce_motion());
        let facts = self.view_model.read(cx).model().level_facts(now);
        if self.meters.see(&facts, moves, now) {
            cx.notify();
        }
    }

    fn meter(&self, row: LevelRow, label_width: Rems, cx: &App) -> impl IntoElement + use<> {
        let shown = self.meters.shown();

        self.spoken(row)
            .flex()
            .items_center()
            .h(LEVEL_ROW)
            .gap(GAP_ROW)
            .child(
                div()
                    .flex_none()
                    .w(label_width)
                    .child(Text::new_inaccessible(label(row).into())),
            )
            .children(shown.bar(row).map(|shown| bar(shown, cx)))
            .child(number(shown.text(row), cx).map(|number| match row {
                LevelRow::Cost => number.flex_1(),
                _ => number.flex_none().w(VALUE_COL),
            }))
    }

    /// Says its value as text, because a reader would make a percentage of a number.
    fn spoken(&self, row: LevelRow) -> impl ParentElement + Styled + IntoElement + use<> {
        div()
            .id(id(row))
            .test_support()
            .role(Role::Meter)
            .aria_label(spoken_name(row))
            .aria_value(self.meters.shown().spoken(row).to_owned())
    }

    fn rows(&self, cx: &App) -> Div {
        let rest = self.meters.shown().rest();
        let last = match rest {
            Some(rest) => sentence(rest, cx).min_h(LEVEL_ROW).into_any_element(),
            None => self.meter(LevelRow::Cost, LABEL_COL, cx).into_any_element(),
        };
        let bars = [
            LevelRow::Input,
            LevelRow::Output,
            LevelRow::Removed,
            LevelRow::Compressed,
        ];

        div()
            .children(bars.map(|row| self.meter(row, LABEL_COL, cx)))
            .child(last)
    }

    /// Two lines. The meters of the second one lie over its text.
    fn short_rows(&self, cx: &App) -> Div {
        let shown = self.meters.shown();
        let sound = [LevelRow::Input, LevelRow::Output].map(|row| {
            div()
                .flex_1()
                .min_w_0()
                .child(self.meter(row, SHORT_LABEL_COL, cx))
        });
        let mut over_the_text = vec![LevelRow::Removed, LevelRow::Compressed];
        let line = match shown.rest() {
            Some(rest) => sentence(rest, cx).into_any_element(),
            None => {
                over_the_text.push(LevelRow::Cost);
                let is_warning = shown.text(LevelRow::Cost).is_warning;
                let text = shown.short_line().to_owned();
                number(&LevelText { text, is_warning }, cx)
                    .justify_start()
                    .into_any_element()
            }
        };

        div()
            .child(div().flex().gap(GAP_GROUP).children(sound))
            .child(
                div().relative().pt(GAP_PART).child(line).child(
                    div().absolute().inset_0().flex().children(
                        over_the_text
                            .into_iter()
                            .map(|row| self.spoken(row).flex_1()),
                    ),
                ),
            )
    }
}

impl Render for Levels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_low = Layout::of(window) == Layout::Compact;
        let heading = heading("levels", "Levels", cx);
        let (heading, rows, inset) = if is_low {
            let unseen = div().absolute().size_0().overflow_hidden().child(heading);
            (unseen, self.short_rows(cx), GAP_LABEL)
        } else {
            (div().child(heading), self.rows(cx), SECTION_TOP)
        };

        div()
            .id("levels")
            .test_support()
            .role(Role::Group)
            .aria_label("Levels")
            .relative()
            .w_full()
            .py(inset)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(heading)
            .child(rows)
    }
}

fn id(row: LevelRow) -> &'static str {
    match row {
        LevelRow::Input => "level-in",
        LevelRow::Output => "level-out",
        LevelRow::Removed => "level-removed",
        LevelRow::Compressed => "level-compressed",
        LevelRow::Cost => "level-cpu",
    }
}

fn label(row: LevelRow) -> &'static str {
    match row {
        LevelRow::Input => "In",
        LevelRow::Output => "Out",
        LevelRow::Removed => "Removed",
        LevelRow::Compressed => "Compressed",
        LevelRow::Cost => "CPU",
    }
}

fn spoken_name(row: LevelRow) -> &'static str {
    match row {
        LevelRow::Input => "Level in",
        LevelRow::Output => "Level out",
        LevelRow::Removed => "Removed noise",
        LevelRow::Compressed => "Compressed",
        LevelRow::Cost => "CPU per frame",
    }
}

pub fn bar(shown: Bar, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let part = || div().absolute().top_0().bottom_0().bg(theme.foreground);

    div()
        .relative()
        .flex_1()
        .h(METER_HEIGHT)
        .border(METER_EDGE)
        .border_color(theme.input)
        .overflow_hidden()
        .child(part().left_0().w(relative(shown.fill)))
        .children(
            shown
                .peak
                .map(|peak| part().left(relative(peak)).ml(-PEAK_MARK).w(PEAK_MARK)),
        )
}

/// A warning has its own shape, so it doesn't hang on the color.
pub fn number(shown: &LevelText, cx: &App) -> Div {
    let theme = cx.theme();

    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(GAP_PART)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .when(shown.is_warning, |this| {
            let warning = Icon::new(IconName::TriangleAlert);
            this.child(warning.xsmall().text_color(theme.warning))
        })
        .child(Text::new_inaccessible(shown.text.clone().into()))
}

fn sentence(rest: &'static str, cx: &App) -> impl Styled + IntoElement + use<> {
    div()
        .id("levels-rest")
        .test_support()
        .role(Role::Status)
        .aria_label(rest)
        .flex()
        .items_center()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(Text::new_inaccessible(rest.into()))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::ElementSnapshot;
    use gpui_kit::{Role, TestAppContext, px, size};
    use mic_settings_dsp::{Chain, FRAME_SAMPLES, NullRemover};
    use mic_settings_state::Engine;

    use crate::ui::test_page::{Given, TestPage};
    use crate::ui::tokens::{HEARTBEAT_LOST, METER_FRAME, METER_SPOKEN, STATUS_SETTLE};

    const NAMES: [&str; 5] = [
        "Level in",
        "Level out",
        "Removed noise",
        "Compressed",
        "CPU per frame",
    ];
    const NO_APP: &str =
        "No app is using the microphone. Turn on the live monitor to see the levels move.";

    fn work(page: &TestPage, amplitude: f32, cx: &mut TestAppContext) {
        let mut host = Engine::open(Chain::new(Box::new(NullRemover)), &page.files.state);
        let looks = METER_SPOKEN.as_millis() / METER_FRAME.as_millis() + 1;
        for _ in 0..looks {
            // A sine at a multiple of the frame rate, so every frame has the same peak.
            let input: [f32; FRAME_SAMPLES] = std::array::from_fn(|n| {
                amplitude * (n as f32 * std::f32::consts::TAU / 48.0).sin()
            });
            host.process(&input, &mut [0.0; FRAME_SAMPLES]);
            page.wait(METER_FRAME, cx);
        }
    }

    fn meter(page: &TestPage, name: &str, cx: &mut TestAppContext) -> ElementSnapshot {
        page.find(name, cx).unwrap_or_else(|| panic!("no {name}"))
    }

    #[gpui_kit::test]
    async fn at_rest_every_meter_says_none_and_one_line_says_why(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        assert_eq!(page.labels_of(Role::Meter, cx), NAMES[..4]);
        for name in &NAMES[..4] {
            let meter = meter(&page, name, cx);
            assert_eq!(meter.value(), Some("none"), "{name}");
            assert_eq!(meter.numeric_value(), None);
        }
        assert!(page.find(NO_APP, cx).is_some());
    }

    #[gpui_kit::test]
    async fn a_sound_shows_in_words_a_reader_can_say(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        work(&page, 0.1, cx);

        assert_eq!(page.labels_of(Role::Meter, cx), NAMES);
        let input = meter(&page, "Level in", cx);
        assert_eq!(input.value(), Some("minus 23 decibels, peak minus 20"));
        assert_eq!(input.numeric_value(), None);
        let compressed = meter(&page, "Compressed", cx);
        assert_eq!(compressed.value(), Some("off"));
        let cost = meter(&page, "CPU per frame", cx);
        assert!(
            cost.value().unwrap().contains(" milliseconds, "),
            "{cost:?}"
        );
        assert!(page.find(NO_APP, cx).is_none());
    }

    #[gpui_kit::test]
    async fn full_scale_is_said_and_not_only_colored(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;

        work(&page, 1.0, cx);

        let input = meter(&page, "Level in", cx);
        assert_eq!(input.value(), Some("too loud, peak 0 decibels"));
    }

    #[gpui_kit::test]
    async fn the_meters_rest_after_the_last_frame(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        work(&page, 0.1, cx);

        page.wait(HEARTBEAT_LOST + STATUS_SETTLE, cx);

        assert_eq!(meter(&page, "Level in", cx).value(), Some("none"));
        assert!(page.find(NO_APP, cx).is_some());
    }

    #[gpui_kit::test]
    async fn bypass_turns_two_meters_off_at_once(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        work(&page, 0.1, cx);
        assert_eq!(
            meter(&page, "Removed noise", cx).value(),
            Some("0 decibels")
        );

        page.press("tab tab space", cx);

        assert_eq!(meter(&page, "Removed noise", cx).value(), Some("off"));
    }

    #[gpui_kit::test]
    async fn a_low_window_keeps_every_meter_for_a_reader(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let height = |cx: &mut TestAppContext| {
            let levels = page.find_as(Role::Group, "Levels", cx).unwrap();
            levels.bounds().size.height
        };
        let regular = height(cx);
        cx.simulate_window_resize(page.window, size(px(480.0), px(480.0)));
        cx.run_until_parked();

        work(&page, 0.1, cx);

        assert_eq!(page.labels_of(Role::Meter, cx).len(), NAMES.len());
        let low = height(cx);
        assert!(low < regular / 2.0, "{low} is not much less than {regular}");
        let (input, output) = (
            meter(&page, "Level in", cx).bounds(),
            meter(&page, "Level out", cx).bounds(),
        );
        assert_eq!(input.top(), output.top());
        assert!(input.right() <= output.left());
    }
}
