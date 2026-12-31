use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::collapsible::Collapsible;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mic_settings_dsp::ChainParams;

use crate::ui::dial_row::DialRow;
use crate::ui::eq_table::EqTable;
use crate::ui::model::{COMPRESSOR, Dial, HIGHPASS, LEVEL};
use crate::ui::profile_picker::ProfilePicker;
use crate::ui::section::section;
use crate::ui::switch_row::SwitchRow;
use crate::ui::tokens::GAP_GROUP;
use crate::ui::view_model::ViewModel;

/// A part of the chain that can be off. Its details are only drawn while it is on.
struct Stage {
    id: &'static str,
    label: &'static str,
    help: &'static str,
    parameter: fn(&mut ChainParams) -> &mut bool,
}

const HIGH_PASS_STAGE: Stage = Stage {
    id: "highpass",
    label: "High-pass",
    help: "Cuts rumble below this frequency",
    parameter: |params| &mut params.highpass_enabled,
};

const EQ_STAGE: Stage = Stage {
    id: "eq",
    label: "EQ",
    help: "Four bands",
    parameter: |params| &mut params.eq_enabled,
};

const COMPRESSOR_STAGE: Stage = Stage {
    id: "compressor",
    label: "Compressor",
    help: "Evens out loud and quiet speech",
    parameter: |params| &mut params.compressor_enabled,
};

/// How the voice sounds, and the profile that keeps it.
pub struct Tone {
    view_model: Entity<ViewModel>,
    profile: Entity<ProfilePicker>,
    highpass: Entity<DialRow>,
    eq: Entity<EqTable>,
    compressor: Vec<Entity<DialRow>>,
    level: Vec<Entity<DialRow>>,
    /// The error of the picker and the range line, as they are on the page now.
    sentences: [Option<SharedString>; 2],
    /// The one of them that came last.
    spoken: SharedString,
    _subscriptions: [Subscription; 2],
}

impl Tone {
    pub fn new(
        view_model: Entity<ViewModel>,
        page: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut row = |dial: &'static Dial, cx: &mut Context<Self>| {
            cx.new(|cx| DialRow::new(dial, view_model.clone(), window, cx))
        };
        let highpass = row(&HIGHPASS, cx);
        let compressor = COMPRESSOR.iter().map(|dial| row(dial, cx)).collect();
        let level = LEVEL.iter().map(|dial| row(dial, cx)).collect();
        let eq = cx.new(|cx| EqTable::new(view_model.clone(), page, window, cx));
        let subscriptions = [
            cx.observe(&view_model, |this, _, cx| this.follow_sentences(cx)),
            cx.observe(&eq, |this, _, cx| this.follow_sentences(cx)),
        ];

        Self {
            profile: cx.new(|cx| ProfilePicker::new(view_model.clone(), window, cx)),
            highpass,
            eq,
            compressor,
            level,
            sentences: Default::default(),
            spoken: SharedString::default(),
            _subscriptions: subscriptions,
            view_model,
        }
    }

    fn follow_sentences(&mut self, cx: &mut Context<Self>) {
        let notice = self.view_model.read(cx).model().profiles().notice();
        let sentences = [
            notice.map(|notice| notice.to_owned().into()),
            self.eq.read(cx).range_line(),
        ];

        let new = sentences
            .iter()
            .zip(&self.sentences)
            .find_map(|(now, before)| now.as_ref().filter(|_| now != before));
        if let Some(new) = new {
            self.spoken = new.clone();
        } else if !sentences.contains(&Some(self.spoken.clone())) {
            // A region is silent when the same text comes twice in a row.
            self.spoken = SharedString::default();
        }
        self.sentences = sentences;
        cx.notify();
    }

    fn stage(&self, stage: &Stage, details: AnyElement, cx: &App) -> impl IntoElement + use<> {
        let model = self.view_model.read(cx).model();
        let controls = model.controls();
        let mut params = *model.params();
        let parameter = stage.parameter;
        let is_on = *parameter(&mut params);
        let view_model = self.view_model.clone();

        Collapsible::new()
            .motion_id((ElementId::from(stage.id), "details"))
            .open(is_on)
            .w_full()
            .child(
                SwitchRow::new(stage.id, stage.label, controls.help(stage.help))
                    .on(is_on)
                    .disabled(controls.are_disabled())
                    .on_change(move |is_on, _, cx| {
                        view_model.update(cx, |view_model, cx| {
                            view_model.change(|params| *parameter(params) = is_on, cx);
                        });
                    }),
            )
            // Gone at once when it closes, or Tab could still land in it.
            .when(is_on, |this| this.content(details))
    }
}

impl Render for Tone {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = |rows: &[Entity<DialRow>]| div().w_full().children(rows.iter().cloned());

        let spoken = LiveRegion::new("tone-spoken", self.spoken.clone())
            .absolute()
            .size_0()
            .overflow_hidden();

        section("tone", "Tone", cx).child(spoken).child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(GAP_GROUP)
                .child(self.profile.clone())
                .child(self.stage(
                    &HIGH_PASS_STAGE,
                    self.highpass.clone().into_any_element(),
                    cx,
                ))
                .child(self.stage(&EQ_STAGE, self.eq.clone().into_any_element(), cx))
                .child(self.stage(
                    &COMPRESSOR_STAGE,
                    rows(&self.compressor).into_any_element(),
                    cx,
                ))
                .child(
                    rows(&self.level).child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(text!("The limiter is always on.")),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Role, TestAppContext, px, size};
    use mic_settings_dsp::ChainParams;
    use mic_settings_state::Profile;

    use crate::ui::test_page::{Given, StateFile, TestPage};
    use crate::ui::tokens::{METER_FRAME, SAVE_AFTER, STATUS_SETTLE};

    fn all_stages() -> ChainParams {
        ChainParams {
            highpass_enabled: true,
            eq_enabled: true,
            compressor_enabled: true,
            ..Default::default()
        }
    }

    async fn open_with_all_stages(cx: &mut TestAppContext) -> TestPage {
        TestPage::open(Given { params: all_stages(), ..Default::default() }, cx).await
    }

    #[gpui_kit::test]
    async fn tab_walks_through_every_stage_that_is_on(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;
        page.tab_to("Strength in percent", cx);

        let mut walked = Vec::new();
        for _ in 0..24 {
            page.press("tab", cx);
            let control = page.focused(cx).unwrap();
            walked.push(control.label().unwrap().to_owned());
        }

        let expected = [
            "Profile",
            "Save as, profile",
            "High-pass",
            "High-pass frequency in hertz",
            "EQ",
            "Low shelf, frequency in hertz",
            "Low shelf, gain in decibels",
            "Low shelf, Q",
            "Peak 1, frequency in hertz",
            "Peak 1, gain in decibels",
            "Peak 1, Q",
            "Peak 2, frequency in hertz",
            "Peak 2, gain in decibels",
            "Peak 2, Q",
            "High shelf, frequency in hertz",
            "High shelf, gain in decibels",
            "High shelf, Q",
            "Compressor",
            "Threshold in decibels",
            "Ratio to one",
            "Attack in milliseconds",
            "Release in milliseconds",
            "Makeup in decibels",
            "Limiter ceiling in decibels",
        ];
        assert_eq!(walked, expected);
    }

    #[gpui_kit::test]
    async fn every_control_has_the_role_of_the_design(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;

        let fields = page.labels_of(Role::SpinButton, cx);
        assert_eq!(fields.len(), 12);
        assert_eq!(fields[0], "Low shelf, frequency in hertz");
        assert_eq!(fields[11], "High shelf, Q");
        let gain = page
            .find_as(Role::SpinButton, "Low shelf, gain in decibels", cx)
            .unwrap();
        assert_eq!(gain.numeric_value(), Some(0.0));

        for (name, help) in [
            ("High-pass", "Cuts rumble below this frequency"),
            ("EQ", "Four bands"),
            ("Compressor", "Evens out loud and quiet speech"),
        ] {
            let switch = page.find(name, cx).unwrap();
            assert_eq!(switch.role(), Some(Role::Switch));
            assert_eq!(switch.checked(), Some(true));
            assert_eq!(switch.description(), Some(help));
        }
    }

    #[gpui_kit::test]
    async fn every_slider_goes_to_both_ends_by_key_and_no_step_beyond(cx: &mut TestAppContext) {
        type Parameter = fn(&ChainParams) -> f32;
        let sliders: [(&str, f32, f32, Parameter); 8] = [
            ("High-pass frequency in hertz", 20.0, 300.0, |params| {
                params.highpass_hz
            }),
            ("Threshold in decibels", -60.0, 0.0, |params| {
                params.compressor.threshold_db
            }),
            ("Ratio to one", 1.0, 20.0, |params| params.compressor.ratio),
            ("Attack in milliseconds", 0.1, 100.0, |params| {
                params.compressor.attack_ms
            }),
            ("Release in milliseconds", 10.0, 1_000.0, |params| {
                params.compressor.release_ms
            }),
            ("Makeup in decibels", 0.0, 24.0, |params| {
                params.compressor.makeup_db
            }),
            ("Limiter ceiling in decibels", -12.0, 0.0, |params| {
                params.limiter_ceiling_db
            }),
            ("Output level in decibels", -24.0, 24.0, |params| {
                params.output_gain_db
            }),
        ];
        let page = open_with_all_stages(cx).await;

        for (name, min, max, parameter) in sliders {
            page.tab_to(name, cx);
            for (keys, value) in [("home", min), ("left", min), ("end", max), ("right", max)] {
                page.press(keys, cx);

                let params = page.params_in_block();
                assert_eq!(parameter(&params), value, "{name} after {keys}");
                assert_eq!(params.check(), Ok(()));
                let slider = page.focused(cx).unwrap();
                assert_eq!(slider.numeric_value(), Some(f64::from(value)), "{name}");
            }
        }
    }

    #[gpui_kit::test]
    async fn a_slider_moves_by_the_step_of_the_design(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;

        page.tab_to("High-pass frequency in hertz", cx);
        page.press("right up pageup left", cx);
        assert_eq!(page.params_in_block().highpass_hz, 91.0);
        page.tab_to("Attack in milliseconds", cx);
        page.press("right", cx);
        assert_eq!(page.params_in_block().compressor.attack_ms, 5.1);
        page.tab_to("Output level in decibels", cx);
        page.press("left", cx);
        assert_eq!(page.params_in_block().output_gain_db, -0.5);
    }

    #[gpui_kit::test]
    async fn up_and_down_in_a_number_field_count_at_once(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;

        page.tab_to("Low shelf, frequency in hertz", cx);
        page.press("up", cx);
        assert_eq!(page.params_in_block().eq[0].frequency_hz, 130.0);
        page.press("tab down down", cx);
        assert_eq!(page.params_in_block().eq[0].gain_db, -1.0);
        page.press("tab up", cx);
        assert_eq!(page.params_in_block().eq[0].q, 0.8);
    }

    #[gpui_kit::test]
    async fn a_typed_number_counts_on_enter_or_on_leaving(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;

        page.tab_to("Peak 1, frequency in hertz", cx);
        page.type_text("650", cx);
        assert_eq!(page.params_in_block().eq[1].frequency_hz, 400.0);
        page.press("enter", cx);
        assert_eq!(page.params_in_block().eq[1].frequency_hz, 650.0);

        page.press("tab", cx);
        page.type_text("-3.5", cx);
        page.press("tab", cx);
        assert_eq!(page.params_in_block().eq[1].gain_db, -3.5);
    }

    #[gpui_kit::test]
    async fn a_number_out_of_range_is_corrected_and_the_range_is_said(cx: &mut TestAppContext) {
        let line = "Gain goes from -18 to 18.";
        let page = open_with_all_stages(cx).await;

        page.tab_to("High shelf, gain in decibels", cx);
        page.type_text("40", cx);
        page.press("enter", cx);
        assert_eq!(page.params_in_block().eq[3].gain_db, 18.0);
        assert!(page.find(line, cx).is_some());
        let name = "High shelf, gain in decibels";
        let field = page.find_as(Role::SpinButton, name, cx).unwrap();
        assert_eq!(field.numeric_value(), Some(18.0));

        page.press("down", cx);
        assert_eq!(page.params_in_block().eq[3].gain_db, 17.5);
        assert!(page.find(line, cx).is_none());

        page.press("up up", cx);
        assert!(page.find(line, cx).is_some());
        page.tab_to("Compressor", cx);
        assert!(page.find(line, cx).is_some());
        page.press("space", cx);
        assert!(page.find(line, cx).is_none());
    }

    #[gpui_kit::test]
    async fn the_range_line_and_the_field_are_both_in_view(cx: &mut TestAppContext) {
        for height in [864.0, 704.0, 480.0] {
            for name in [
                "Low shelf, gain in decibels",
                "High shelf, gain in decibels",
            ] {
                for key in ["enter", "tab"] {
                    let page = open_with_all_stages(cx).await;
                    cx.simulate_window_resize(page.window, size(px(480.0), px(height)));
                    cx.run_until_parked();

                    page.tab_to(name, cx);
                    page.type_text("40", cx);
                    page.press(key, cx);

                    let line = page.find("Gain goes from -18 to 18.", cx).unwrap();
                    let field = page.focused(cx).unwrap();
                    let view = page.with_window(cx, |window, _| window.find("page").bounds());
                    for shown in [line.bounds(), field.bounds()] {
                        assert!(
                            shown.top() >= view.top() && shown.bottom() <= view.bottom(),
                            "{shown:?} in {view:?} after {key} in {name} at {height}"
                        );
                    }
                }
            }
        }
    }

    #[gpui_kit::test]
    async fn a_closed_number_field_leaves_the_tab_order_but_keeps_its_focus(
        cx: &mut TestAppContext,
    ) {
        let name = "Low shelf, gain in decibels";
        let page = open_with_all_stages(cx).await;
        // A folder in its place can't be replaced by a file.
        std::fs::create_dir_all(page.files.settings.join("in the way")).unwrap();
        page.tab_to(name, cx);
        page.press("up", cx);
        page.wait(SAVE_AFTER + STATUS_SETTLE + METER_FRAME * 2, cx);

        for role in [Role::SpinButton, Role::TextInput] {
            let field = page.find_as(role, name, cx).unwrap();
            assert_eq!(field.disabled(), Some(true), "{role:?}");
        }
        assert_eq!(page.focused(cx).unwrap().label(), Some(name));
        page.press("up", cx);
        page.type_text("9", cx);
        assert_eq!(page.params_in_block().eq[0].gain_db, 0.5);

        let neighbour = page.find_as(Role::TextInput, "Low shelf, Q", cx).unwrap();
        let press_at = neighbour.bounds().center();
        page.with_window(cx, |window, cx| window.drag(press_at, press_at, cx));
        assert_eq!(page.focused(cx).unwrap().label(), Some(name));

        for key in ["tab", "shift-tab"] {
            for _ in 0..20 {
                page.press(key, cx);
                let control = page.focused(cx).unwrap();
                assert_ne!(control.disabled(), Some(true), "{control:?} after {key}");
            }
        }
    }

    #[gpui_kit::test]
    async fn a_reader_hears_the_range_line_and_the_errors_of_the_picker(cx: &mut TestAppContext) {
        let quiet = ChainParams { strength: 0.5, ..all_stages() };
        let given = Given {
            params: all_stages(),
            profiles: vec![("Voice", quiet)],
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        let spoken = |cx: &mut TestAppContext| page.spoken("tone-spoken", cx);
        assert_eq!(spoken(cx), None);

        page.tab_to("High shelf, gain in decibels", cx);
        page.type_text("40", cx);
        page.press("enter", cx);
        let line = "Gain goes from -18 to 18.";
        assert_eq!(spoken(cx).as_deref(), Some(line));

        std::fs::remove_file(page.files.profiles.join("Voice.toml")).unwrap();
        page.tab_to("Profile", cx);
        page.press("enter down enter tab enter", cx);
        let notice = "Could not load “Voice”. The file is gone. Nothing changed.";
        assert_eq!(spoken(cx).as_deref(), Some(notice));
        assert!(page.find(line, cx).is_some());

        page.tab_to("Compressor", cx);
        page.press("space", cx);
        assert!(page.find(line, cx).is_none());
        assert_eq!(
            spoken(cx).as_deref(),
            Some(notice),
            "it is still on the page"
        );
    }

    #[gpui_kit::test]
    async fn an_empty_field_goes_back_to_the_last_good_number(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;

        page.tab_to("Peak 2, Q", cx);
        page.press("backspace enter", cx);

        assert_eq!(page.params_in_block().eq[2].q, 1.0);
        let field = page.find_as(Role::SpinButton, "Peak 2, Q", cx).unwrap();
        assert_eq!(field.numeric_value(), Some(1.0));
    }

    #[gpui_kit::test]
    async fn a_stage_that_closes_keeps_the_focus_and_its_values(cx: &mut TestAppContext) {
        let page = open_with_all_stages(cx).await;
        page.tab_to("Threshold in decibels", cx);
        page.press("home shift-tab space", cx);

        assert_eq!(page.focused(cx).unwrap().label(), Some("Compressor"));
        let params = page.params_in_block();
        assert!(!params.compressor_enabled);
        assert_eq!(params.compressor.threshold_db, -60.0);
        page.press("tab", cx);
        let next = page.focused(cx).unwrap();
        assert_eq!(next.label(), Some("Limiter ceiling in decibels"));
    }

    #[gpui_kit::test]
    async fn a_profile_without_changes_to_lose_loads_at_once(cx: &mut TestAppContext) {
        let quiet = ChainParams { strength: 0.5, ..all_stages() };
        let given = Given {
            profiles: vec![("Voice", quiet)],
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        let picker = page.find("Profile", cx).unwrap();
        assert_eq!(picker.value(), Some("K669 (built in)"));

        page.tab_to("Profile", cx);
        page.press("enter down enter", cx);

        assert_eq!(page.params_in_block(), quiet);
        let picker = page.find("Profile", cx).unwrap();
        assert_eq!(picker.value(), Some("Voice"));
        let slider = page.find("Strength in percent", cx).unwrap();
        assert_eq!(slider.numeric_value(), Some(50.0));
        assert!(page.find("Threshold in decibels", cx).is_some());
    }

    #[gpui_kit::test]
    async fn an_inactive_window_draws_no_primary_button_in_a_dialog(cx: &mut TestAppContext) {
        for (control, keys, button) in [
            ("Profile", "enter down enter", "Load"),
            ("Save as, profile", "enter r", "Save"),
        ] {
            let given = Given {
                profiles: vec![("Voice", ChainParams::default())],
                params: ChainParams { strength: 0.5, ..Default::default() },
                ..Default::default()
            };
            let page = TestPage::open(given, cx).await;
            page.tab_to(control, cx);
            page.press(keys, cx);
            // The dialog fades in.
            page.wait(STATUS_SETTLE, cx);
            assert!(page.is_primary(button, cx), "{button}");

            page.deactivate(cx);
            assert!(!page.is_primary(button, cx), "{button}");
        }
    }

    #[gpui_kit::test]
    async fn changes_are_only_thrown_away_after_a_question(cx: &mut TestAppContext) {
        let quiet = ChainParams { strength: 0.5, ..all_stages() };
        let given = Given {
            profiles: vec![("Voice", quiet)],
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        page.tab_to("Remove mouse", cx);
        page.press("space", cx);
        let changed = page.params_in_block();
        let picked = |cx: &mut TestAppContext| {
            let picker = page.find("Profile", cx).unwrap();
            picker.value().unwrap().to_owned()
        };
        assert_eq!(picked(cx), "K669, changed");

        page.tab_to("Profile", cx);
        page.press("enter down enter", cx);
        let question = page.find("Load “Voice”?", cx).unwrap();
        assert_eq!(question.role(), Some(Role::AlertDialog));
        let body = "Your changes to “K669” are not saved as a profile and will be lost.";
        assert_eq!(question.description(), Some(body));
        assert_eq!(page.focused(cx).unwrap().label(), Some("Cancel"));
        page.press("enter", cx);
        assert_eq!(page.params_in_block(), changed);
        assert_eq!(picked(cx), "K669, changed");
        assert_eq!(page.focused(cx).unwrap().label(), Some("Profile"));

        page.press("enter down enter tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Load"));
        page.press("enter", cx);
        assert_eq!(page.params_in_block(), quiet);
        assert_eq!(picked(cx), "Voice");
    }

    #[gpui_kit::test]
    async fn the_tone_is_saved_under_a_name_by_keyboard(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to("Strength in percent", cx);
        page.press("home tab tab enter", cx);

        assert_eq!(page.focused(cx).unwrap().label(), Some("Name"));
        let save = page.find("Save", cx).unwrap();
        assert_eq!(save.disabled(), Some(true));
        page.press("enter", cx);
        assert!(
            page.find("Save profile", cx).is_some(),
            "an empty name was taken"
        );
        page.type_text("k669", cx);
        let refusal = "K669 is built in and cannot be replaced. Pick another name.";
        assert!(page.find(refusal, cx).is_some());
        page.type_text("/", cx);
        let refusal = "A name cannot contain \\ / : * ? \" < > |";
        assert!(page.find(refusal, cx).is_some());

        page.press("ctrl-a", cx);
        page.type_text("Night", cx);
        page.press("enter", cx);

        assert!(page.files.profiles.join("Night.toml").exists());
        let picker = page.find("Profile", cx).unwrap();
        assert_eq!(picker.value(), Some("Night"));
        // Kit gives the focus back once the dialog has faded.
        page.wait(SAVE_AFTER, cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Save as, profile"));
    }

    #[gpui_kit::test]
    async fn a_taken_name_is_replaced_and_escape_saves_nothing(cx: &mut TestAppContext) {
        let given = Given {
            profiles: vec![("Voice", ChainParams::default())],
            params: ChainParams { strength: 0.5, ..Default::default() },
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        let file = page.files.profiles.join("Voice.toml");
        let before = std::fs::read_to_string(&file).unwrap();
        page.tab_to("Save as, profile", cx);

        page.press("enter", cx);
        page.type_text("voice", cx);
        assert!(
            page.find("“Voice” exists. Saving replaces it.", cx)
                .is_some()
        );
        assert!(page.find("Replace", cx).is_some());
        page.press("escape", cx);
        assert!(page.find("Save profile", cx).is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

        page.press("enter", cx);
        page.type_text("voice", cx);
        page.press("tab tab enter", cx);
        assert_ne!(std::fs::read_to_string(&file).unwrap(), before);
        let picker = page.find("Profile", cx).unwrap();
        assert_eq!(picker.value(), Some("Voice"));
    }

    #[gpui_kit::test]
    async fn a_picker_that_closes_under_the_focus_lets_tab_go_on(cx: &mut TestAppContext) {
        for (key, next) in [("tab", "Record 10 s"), ("shift-tab", "Repair")] {
            let given = Given {
                profiles: vec![("Voice", ChainParams { strength: 0.5, ..Default::default() })],
                ..Default::default()
            };
            let page = TestPage::open(given, cx).await;
            // A folder in its place can't be replaced by a file.
            std::fs::create_dir_all(page.files.settings.join("in the way")).unwrap();
            page.tab_to("Profile", cx);
            page.press("enter down enter", cx);
            page.wait(SAVE_AFTER + STATUS_SETTLE + METER_FRAME, cx);
            let picker = page.find_as(Role::ComboBox, "Profile", cx).unwrap();
            assert_eq!(picker.disabled(), Some(true));
            assert_eq!(page.focused(cx).unwrap().label(), Some("Profile"));

            page.press(key, cx);

            let focused = page.focused(cx).unwrap();
            assert_eq!(focused.label(), Some(next), "after {key}");
        }
    }

    #[gpui_kit::test]
    async fn a_profile_copied_in_by_hand_counts_as_taken(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to("Save as, profile", cx);
        let file = page.files.profiles.join("Voice.toml");
        let copied = ChainParams { strength: 0.5, ..Default::default() };
        Profile::new(&copied).unwrap().save(&file).unwrap();

        page.press("enter", cx);
        page.type_text("voice", cx);

        assert!(page.find("Replace", cx).is_some());
        page.press("tab tab enter", cx);
        assert_ne!(
            Profile::load(&file).unwrap(),
            Profile::new(&copied).unwrap()
        );
    }

    #[gpui_kit::test]
    async fn a_bad_file_is_refused_in_words_and_changes_nothing(cx: &mut TestAppContext) {
        let given = Given {
            profiles: vec![("Voice", ChainParams { strength: 0.5, ..Default::default() })],
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        let file = page.files.profiles.join("Voice.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("ratio = 3.0", "ratio = 30.0")).unwrap();

        page.tab_to("Profile", cx);
        page.press("enter down enter", cx);

        let notice = "Could not load “Voice”. compressor.ratio in the file is missing or out of \
                      range. Nothing changed.";
        assert!(page.find(notice, cx).is_some());
        assert_eq!(page.params_in_block(), ChainParams::default());
        let picker = page.find("Profile", cx).unwrap();
        assert_eq!(picker.value(), Some("K669 (built in)"));
    }

    #[gpui_kit::test]
    async fn nothing_under_tone_moves_while_changes_cannot_be_saved(cx: &mut TestAppContext) {
        let given = Given {
            state_file: StateFile::Damaged,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;

        for name in [
            "Profile",
            "Save as, profile",
            "High-pass",
            "High-pass frequency in hertz",
            "EQ",
            "Compressor",
            "Limiter ceiling in decibels",
            "Output level in decibels",
        ] {
            let control = page.find(name, cx).unwrap();
            assert_eq!(control.disabled(), Some(true), "{name}");
        }
        let high_pass = page.find("High-pass", cx).unwrap();
        let reason = "Changes cannot be saved right now.";
        assert_eq!(high_pass.description(), Some(reason));
    }
}
