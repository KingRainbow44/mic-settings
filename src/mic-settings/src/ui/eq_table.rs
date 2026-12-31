use gpui_kit::base::StepAction;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState, NumberInputEvent};
use gpui_kit::*;
use mic_settings_dsp::ChainParams;

use crate::ui::model::{BAND_NAMES, BandField, Direction, Taken};
use crate::ui::number_field::NumberField;
use crate::ui::reveal::reveal_with_focus;
use crate::ui::tokens::{BAND_COL, GAP_LABEL};
use crate::ui::view_model::ViewModel;

/// Four bands with a frequency, a gain and a Q each.
pub struct EqTable {
    view_model: Entity<ViewModel>,
    /// Row by row, as Tab walks them.
    cells: Vec<Cell>,
    /// The column that was out of range, and the sound since then. The next change ends it.
    corrected: Option<(BandField, ChainParams)>,
    page: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

struct Cell {
    band: usize,
    field: BandField,
    input: Entity<InputState>,
    /// The number we put there, so we can tell what was typed since.
    shown: String,
}

impl EqTable {
    pub fn new(
        view_model: Entity<ViewModel>,
        page: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let bands = view_model.read(cx).model().params().eq;
        let mut subscriptions = vec![cx.observe_in(&view_model, window, |this, _, window, cx| {
            this.show_numbers(window, cx);
        })];
        let mut cells = Vec::new();
        for (band, params) in bands.iter().enumerate() {
            for field in BandField::ALL {
                let shown = field.text(params);
                let input = number_input(&shown, window, cx);
                subscriptions.extend(follow(&input, cells.len(), window, cx));
                cells.push(Cell { band, field, input, shown });
            }
        }

        Self {
            view_model,
            cells,
            corrected: None,
            page: page.clone(),
            _subscriptions: subscriptions,
        }
    }

    /// Says which numbers a column takes, after one that was out of range.
    pub fn range_line(&self) -> Option<SharedString> {
        self.corrected.map(|(field, _)| field.range_line().into())
    }

    /// A profile can change the numbers. What is typed right now stays.
    fn show_numbers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = *self.view_model.read(cx).model().params();
        self.corrected
            .take_if(|(_, corrected)| *corrected != params);
        for cell in &mut self.cells {
            let text = cell.field.text(&params.eq[cell.band]);
            if text != cell.shown {
                cell.show(text, window, cx);
            }
        }
        cx.notify();
    }

    fn step(
        &mut self,
        index: usize,
        action: StepAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let direction = match action {
            StepAction::Increment => Direction::Up,
            StepAction::Decrement => Direction::Down,
        };
        let cell = &self.cells[index];
        let band = self.view_model.read(cx).model().params().eq[cell.band];
        let text = cell.input.read(cx).value();
        let taken = cell.field.stepped(&text, &band, direction);

        self.take(index, taken, window, cx);
    }

    /// Enter, or the focus went somewhere else.
    fn finish_typing(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let cell = &mut self.cells[index];
        let text = cell.input.read(cx).value();
        if text == cell.shown {
            return;
        }

        match cell.field.typed(&text) {
            Some(taken) => self.take(index, taken, window, cx),
            None => cell.show(cell.shown.clone(), window, cx),
        }
    }

    fn take(&mut self, index: usize, taken: Taken, window: &mut Window, cx: &mut Context<Self>) {
        let cell = &mut self.cells[index];
        let (band, field) = (cell.band, cell.field);
        let params = self.view_model.update(cx, |view_model, cx| {
            view_model.change(|params| field.set(&mut params.eq[band], taken.value), cx);
            *view_model.model().params()
        });

        cell.show(field.text(&params.eq[band]), window, cx);
        self.corrected = taken.was_out_of_range.then_some((field, params));
        cx.notify();
    }

    fn row(&self, cells: &[Cell], is_disabled: bool) -> impl IntoElement + use<> {
        let band = BAND_NAMES[cells[0].band];
        let fields = cells.iter().map(|cell| {
            let spoken_name = format!("{band}, {}", cell.field.spoken_name());
            NumberField::new(spoken_name, &cell.input).disabled(is_disabled)
        });

        columns()
            .child(first_column().child(Text::new_inaccessible(band.into())))
            .children(fields)
    }
}

impl Cell {
    fn show(&mut self, text: String, window: &mut Window, cx: &mut Context<EqTable>) {
        self.input
            .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
        self.shown = text;
    }
}

impl Render for EqTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_disabled = self.view_model.read(cx).model().controls().are_disabled();
        let heads = BandField::ALL.map(|field| {
            div()
                .flex_1()
                .child(Text::new_inaccessible(field.column().into()))
        });
        let rows = self
            .cells
            .chunks(BandField::ALL.len())
            .map(|cells| self.row(cells, is_disabled));
        let muted = cx.theme().muted_foreground;

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(GAP_LABEL)
            .py(GAP_LABEL)
            .child(
                columns()
                    .text_xs()
                    .text_color(muted)
                    .child(first_column().child(Text::new_inaccessible("Band".into())))
                    .children(heads),
            )
            .children(rows)
            .children(self.range_line().map(|line| {
                div()
                    .id("eq-range")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(line.clone())
                    .relative()
                    .child(Text::new_inaccessible(line))
                    .child(reveal_with_focus(&self.page))
            }))
    }
}

fn number_input(text: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        let mut input = InputState::new(window, cx).default_value(text.to_owned());
        // Without a step of its own, Kit leaves Up and Down to us.
        input.set_step(None, window, cx);
        input
    })
}

fn follow(
    input: &Entity<InputState>,
    index: usize,
    window: &mut Window,
    cx: &mut Context<EqTable>,
) -> [Subscription; 2] {
    [
        cx.subscribe_in(
            input,
            window,
            move |this, input, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_typing(index, window, cx);
                }
                // As on the desktop, a number typed after Tab replaces the old one.
                InputEvent::Focus if window.last_input_was_keyboard() => {
                    input.update(cx, |input, cx| input.select_all(window, cx));
                }
                _ => {}
            },
        ),
        cx.subscribe_in(input, window, move |this, _, event, window, cx| {
            let NumberInputEvent::Step(action) = event;
            this.step(index, *action, window, cx);
        }),
    ]
}

fn columns() -> Div {
    div().flex().items_center().w_full().gap(GAP_LABEL)
}

fn first_column() -> Div {
    div().flex_none().w(BAND_COL)
}
