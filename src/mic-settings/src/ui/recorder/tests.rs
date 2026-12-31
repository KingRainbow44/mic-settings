use std::cell::Cell;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Modifiers, MouseButton, Pixels, Point, Role, TestAppContext,
    WindowBounds, WindowOptions, point, px, size,
};
use jiff::civil::date;
use jiff::tz::TimeZone;

use super::bounds_in_corner;
use super::fake_microphones::{FakeMicrophones, MICROPHONE, microphone};
use super::model::{Recorder, Setup};
use super::page::{RecorderPage, Watching};
use crate::record::library;
use crate::record::microphone::Refusal;
use crate::ui::model::System;
use crate::ui::scratch_folder::ScratchFolder;
use crate::ui::test_page::TestWindow;
use crate::ui::theme;
use crate::ui::tokens::{METER_FRAME, SETUP_LOOK, STATUS_SETTLE};

const LOOK_SAMPLES: usize = 2_400;
const FULL: f32 = 672.0;
const SMALL: f32 = 312.0;
const LABELS: [&str; 6] = [
    "Typing",
    "Mouse",
    "Room",
    "Speech",
    "Sounds to keep",
    "Talking while typing",
];

/// The recorder in a window that is never shown, with a microphone that a test plays to.
struct TestRecorder {
    window: TestWindow,
    microphones: FakeMicrophones,
    folder: ScratchFolder,
    looks: Rc<Cell<u32>>,
}

impl TestRecorder {
    async fn open(height: f32, cx: &mut TestAppContext) -> Self {
        Self::with(height, |_| {}, cx).await
    }

    async fn with(
        height: f32,
        prepare: impl FnOnce(&FakeMicrophones),
        cx: &mut TestAppContext,
    ) -> Self {
        let microphones = FakeMicrophones::default();
        prepare(&microphones);
        let folder = ScratchFolder::new().unwrap();
        let looks = Rc::new(Cell::new(0));
        let clock = Rc::clone(&looks);
        let wall_clock = move || {
            let noon = date(2026, 12, 27).at(12, 0, 0, 0);
            noon.to_zoned_datetime(TimeZone::UTC).unwrap() + METER_FRAME * clock.get()
        };
        let setup = Setup {
            name_part: None,
            allow_effects: false,
            out: folder.path().to_owned(),
            microphones: Arc::new(microphones.clone()),
            wall_clock: Box::new(wall_clock),
        };

        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(cx).unwrap();
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(352.0), px(height)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                let recorder = Recorder::new(setup, cx.background_executor().now());
                cx.new(|cx| {
                    RecorderPage::new(recorder, System::Windows, Watching::Nothing, window, cx)
                })
            })
        });
        let (window, _) = opened.await.unwrap();
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();

        Self {
            window: TestWindow { window },
            microphones,
            folder,
            looks,
        }
    }

    fn hear(&self, time: Duration, cx: &mut TestAppContext) {
        self.hear_at(0.1, time, cx);
    }

    fn hear_at(&self, loudness: f32, time: Duration, cx: &mut TestAppContext) {
        for _ in 0..time.as_millis() / METER_FRAME.as_millis() {
            self.microphones.play(&[loudness; LOOK_SAMPLES]);
            self.looks.set(self.looks.get() + 1);
            self.window.wait(METER_FRAME, cx);
        }
    }

    fn hear_seconds(&self, seconds: u64, cx: &mut TestAppContext) {
        self.hear(Duration::from_secs(seconds), cx);
    }

    fn resize(&self, height: f32, cx: &mut TestAppContext) {
        cx.simulate_window_resize(self.window.window, size(px(352.0), px(height)));
        cx.run_until_parked();
    }

    fn center_of(&self, name: &str, cx: &mut TestAppContext) -> Point<Pixels> {
        let control = self.window.find(name, cx);
        control
            .unwrap_or_else(|| panic!("no {name}"))
            .bounds()
            .center()
    }

    /// Clicks, and hears so much before the button goes up again.
    fn click_for(&self, place: Point<Pixels>, held: Duration, cx: &mut TestAppContext) {
        self.window.with_window(cx, |window, cx| {
            window.pointer_down(place, MouseButton::Left, cx);
        });
        self.hear(held, cx);
        self.window.with_window(cx, |window, cx| {
            window.pointer_up(place, MouseButton::Left, cx);
        });
    }

    fn click(&self, name: &str, cx: &mut TestAppContext) {
        let place = self.center_of(name, cx);
        self.click_for(place, METER_FRAME, cx);
    }

    fn saved_seconds(&self) -> f64 {
        let counts = library::count(self.folder.path(), None);
        counts.iter().map(|count| count.seconds).sum()
    }

    fn focused_name(&self, cx: &mut TestAppContext) -> String {
        let focused = self.window.focused(cx).expect("nothing has the focus");
        focused.label().unwrap().to_owned()
    }

    fn is_disabled(&self, name: &str, cx: &mut TestAppContext) -> bool {
        let control = self.window.find(name, cx);
        let control = control.unwrap_or_else(|| panic!("no {name}"));
        control.disabled() == Some(true)
    }

    fn files(&self) -> Vec<String> {
        let mut files = Vec::new();
        for label in fs::read_dir(self.folder.path()).unwrap() {
            for file in fs::read_dir(label.unwrap().path()).unwrap() {
                files.push(file.unwrap().file_name().into_string().unwrap());
            }
        }

        files
    }
}

#[test]
fn the_window_opens_in_the_corner_and_small_on_a_low_screen() {
    let screen =
        |height: f32| Bounds::new(point(px(100.0), px(0.0)), size(px(1_920.0), px(height)));

    let bounds = bounds_in_corner(screen(1_032.0));
    assert_eq!(bounds.size, size(px(352.0), px(672.0)));
    assert_eq!(bounds.bottom_right(), point(px(2_004.0), px(1_016.0)));

    let bounds = bounds_in_corner(screen(700.0));
    assert_eq!(bounds.size, size(px(352.0), px(SMALL)));
    assert_eq!(bounds.bottom_right(), point(px(2_004.0), px(684.0)));
}

#[gpui_kit::test]
async fn tab_walks_the_controls_in_the_order_of_the_design(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(30, cx);
    assert!(recorder.window.focused(cx).is_none());
    recorder.window.tab_to("Keep the last 15 seconds", cx);
    recorder.window.press("enter", cx);
    recorder.hear_seconds(1, cx);
    recorder.window.press("shift-tab shift-tab", cx);

    let mut walked = vec![recorder.focused_name(cx)];
    for _ in 0..5 {
        recorder.window.press("tab", cx);
        walked.push(recorder.focused_name(cx));
    }

    let expected = [
        "Typing, 0.2 of 15 minutes, 1 take",
        "Start recording",
        "Keep the last 15 seconds",
        "Keep the last minute",
        "Keep the last 5 minutes",
        "Undo, delete the last take",
    ];
    assert_eq!(walked, expected);
}

#[gpui_kit::test]
async fn a_label_is_chosen_and_a_take_is_made_and_undone_by_keyboard(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(1, cx);
    window.press("tab down down down", cx);
    let speech = "Speech, 0 of 15 minutes, 0 takes";
    assert_eq!(recorder.focused_name(cx), speech);
    let chosen = window.find_as(Role::RadioButton, speech, cx).unwrap();
    assert_eq!(chosen.checked(), Some(true));
    let belongs = window.spoken("label-spoken", cx).unwrap();
    assert!(belongs.starts_with("Only your voice"), "{belongs}");

    window.press("tab enter", cx);
    assert_eq!(recorder.focused_name(cx), "Stop recording");
    assert!(window.find("Get ready", cx).is_some());
    recorder.hear_seconds(20, cx);
    assert!(window.find("Recording", cx).is_some());
    assert!(window.reads("0:18", cx));
    assert!(recorder.is_disabled("Keep the last minute", cx));
    let said_in_the_take = window.spoken("status-spoken", cx).unwrap();
    assert!(said_in_the_take.starts_with("Listening. "));

    window.press("space", cx);
    recorder.hear_seconds(1, cx);
    assert_eq!(recorder.focused_name(cx), "Start recording");
    assert_eq!(recorder.files(), ["speech_2026-12-27_12-00-02.wav"]);
    assert!(window.reads("Saved. Speech, 18 seconds", cx));
    assert!(window.reads("0:18", cx));

    window.tab_to("Undo, delete the last take", cx);
    window.press("enter", cx);
    recorder.hear_seconds(1, cx);
    assert_eq!(recorder.focused_name(cx), "Start recording");
    assert!(recorder.files().is_empty());
    let deleted = "Deleted speech_2026-12-27_12-00-02.wav. Its sound is gone.";
    assert!(window.reads(deleted, cx));
    assert!(window.find("Undo, delete the last take", cx).is_none());
}

#[gpui_kit::test]
async fn a_click_starts_a_take_and_a_click_ends_it(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(10, cx);
    let click = |name: &str, cx: &mut TestAppContext| {
        let place = recorder.window.find(name, cx).unwrap().bounds().center();
        recorder.window.with_window(cx, |window, cx| {
            window.pointer_down(place, MouseButton::Left, cx);
        });
        // The take must not hear the button go up either.
        recorder.hear(METER_FRAME * 4, cx);
        recorder.window.with_window(cx, |window, cx| {
            window.pointer_up(place, MouseButton::Left, cx);
        });
    };

    click("Start recording", cx);
    recorder.hear_seconds(20, cx);
    click("Stop recording", cx);
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.files(), ["typing_2026-12-27_12-00-11.wav"]);
    let last = recorder.window.find_as(Role::Group, "Last take", cx);
    assert!(last.is_some());
    assert!(recorder.window.reads("Saved. Typing, 18 seconds", cx));
}

#[gpui_kit::test]
async fn a_take_ends_before_the_button_goes_down_and_not_before_it_goes_up(
    cx: &mut TestAppContext,
) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(2, cx);
    recorder.click("Start recording", cx);
    recorder.hear_seconds(20, cx);

    let stop = recorder.center_of("Stop recording", cx);
    recorder.click_for(stop, Duration::from_secs(3), cx);
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.saved_seconds(), 18.0);
}

#[gpui_kit::test]
async fn a_take_ends_before_the_key_goes_down_and_not_before_it_goes_up(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(2, cx);
    window.tab_to("Start recording", cx);
    window.press("enter", cx);
    recorder.hear_seconds(20, cx);

    window.with_window(cx, |window, cx| window.key_down("enter", false, cx));
    recorder.hear_seconds(3, cx);
    window.with_window(cx, |window, cx| window.key_up("enter", cx));
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.saved_seconds(), 18.0);
}

#[gpui_kit::test]
async fn a_key_that_goes_up_or_alt_moves_the_beginning_of_the_take(cx: &mut TestAppContext) {
    let half = Duration::from_millis(500);
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(2, cx);
    window.tab_to("Start recording", cx);
    window.press("enter", cx);

    window.with_window(cx, |window, cx| window.key_down("tab", false, cx));
    recorder.hear(half, cx);
    window.with_window(cx, |window, cx| window.key_up("tab", cx));
    recorder.hear(half, cx);
    window.with_window(cx, |window, cx| {
        window.change_modifiers(Modifiers::alt(), cx)
    });
    recorder.hear(half, cx);
    // Without the last press the take would run by now.
    assert!(window.find("Get ready", cx).is_some());

    window.with_window(cx, |window, cx| {
        window.change_modifiers(Modifiers::none(), cx)
    });
    recorder.hear(half, cx);
    recorder.hear_seconds(9, cx);
    recorder.click("Stop recording", cx);
    recorder.hear_seconds(1, cx);
    assert_eq!(recorder.saved_seconds(), 8.0);
}

/// Types as in a game and as in a text, two keys a second. Nothing in the window uses these keys.
fn type_for(recorder: &TestRecorder, seconds: usize, cx: &mut TestAppContext) {
    let keys = ["w", "space", "d", "left", "enter", "up"];
    for key in keys.iter().cycle().take(seconds * 2) {
        recorder.window.with_window(cx, |window, cx| {
            window.change_modifiers(Modifiers::shift(), cx);
            window.press(key, cx);
            window.change_modifiers(Modifiers::none(), cx);
        });
        recorder.hear(METER_FRAME * 10, cx);
    }
}

#[gpui_kit::test]
async fn keys_that_are_typed_into_the_window_belong_to_the_take(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(2, cx);

    recorder.click("Start recording", cx);
    type_for(&recorder, 20, cx);
    recorder.click("Stop recording", cx);
    recorder.hear_seconds(1, cx);

    // Less the margin at both ends.
    assert_eq!(recorder.saved_seconds(), 18.0);
}

#[gpui_kit::test]
async fn keys_that_are_typed_into_the_window_can_be_kept(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(10, cx);

    type_for(&recorder, 20, cx);
    recorder.click("Keep the last 15 seconds", cx);
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.files(), ["typing_2026-12-27_12-00-14.wav"]);
    assert_eq!(recorder.saved_seconds(), 15.0);
}

#[gpui_kit::test]
async fn clicks_beside_the_controls_belong_to_the_take(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(2, cx);
    let level = recorder.window.find("Level", cx).unwrap().bounds();
    let beside = point(level.left() - px(4.0), level.center().y);

    recorder.click("Start recording", cx);
    for _ in 0..10 {
        recorder.hear(METER_FRAME * 38, cx);
        recorder.click_for(beside, METER_FRAME * 2, cx);
    }
    recorder.click("Stop recording", cx);
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.saved_seconds(), 18.0);
}

#[gpui_kit::test]
async fn a_label_or_a_moved_window_does_not_cost_the_memory(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(40, cx);
    let title = point(px(100.0), px(10.0));
    recorder.click_for(title, METER_FRAME * 4, cx);
    recorder.hear_seconds(8, cx);
    recorder.click("Mouse, 0 of 10 minutes, 0 takes", cx);
    recorder.hear_seconds(8, cx);

    recorder.click("Keep the last 5 minutes", cx);
    recorder.hear_seconds(1, cx);

    assert_eq!(recorder.files(), ["mouse_2026-12-27_12-00-01.wav"]);
    assert_eq!(recorder.saved_seconds(), 38.0);
}

#[gpui_kit::test]
async fn too_short_a_stretch_says_so_every_time(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(4, cx);
    window.tab_to("Keep the last minute", cx);
    window.press("enter", cx);

    let short = "Not saved. Only 0 s are new, and the training needs 5 s or more.";
    let first = window.find(short, cx).expect("no notice");
    assert_eq!(first.role(), Some(Role::Status));
    let result = |cx: &mut TestAppContext| window.reads(short, cx);
    assert!(result(cx));
    recorder.hear_seconds(1, cx);
    window.press("enter", cx);
    assert!(result(cx));
    assert!(recorder.files().is_empty());
    assert_eq!(recorder.focused_name(cx), "Keep the last minute");
}

#[gpui_kit::test]
async fn a_microphone_that_comes_back_opens_the_window_again(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(2, cx);
    window.tab_to("Start recording", cx);
    recorder.microphones.unplug();
    window.wait(STATUS_SETTLE + METER_FRAME * 2, cx);

    assert!(window.find("Microphone unplugged", cx).is_some());
    assert!(recorder.is_disabled("Start recording", cx));
    assert!(recorder.is_disabled("Keep the last 15 seconds", cx));
    assert_eq!(recorder.focused_name(cx), "Start recording");
    let level = window.find("Level", cx).unwrap();
    assert_eq!(level.value(), Some("none"));
    let spoken = window.spoken("status-spoken", cx).unwrap();
    assert!(spoken.starts_with("Microphone unplugged. "), "{spoken}");

    let back = vec![microphone(MICROPHONE, true)];
    recorder.microphones.connect(back);
    window.wait(SETUP_LOOK, cx);
    recorder.hear_seconds(2, cx);
    assert!(window.find("Listening", cx).is_some());
    assert!(!recorder.is_disabled("Start recording", cx));
    let level = window.find("Level", cx).unwrap();
    assert_eq!(level.value(), Some("minus 20 decibels, peak minus 20"));
}

#[gpui_kit::test]
async fn an_installed_chain_closes_both_layouts_and_says_why(cx: &mut TestAppContext) {
    let refuse = |microphones: &FakeMicrophones| {
        let name = MICROPHONE.to_owned();
        microphones.refuse(Some(Refusal::OursInstalled { name }));
    };
    for height in [FULL, SMALL] {
        let recorder = TestRecorder::with(height, refuse, cx).await;
        let window = &recorder.window;
        window.wait(STATUS_SETTLE + METER_FRAME, cx);

        assert!(window.find("Cannot record", cx).is_some());
        assert!(window.reads("Run mic-settings uninstall first", cx));
        assert!(recorder.is_disabled("Start recording", cx));
        let keep = window.find("Keep the last minute", cx);
        assert_eq!(keep.is_some(), height == FULL);
        let picker = window.find_as(Role::ComboBox, "Label", cx);
        assert!(picker.is_none());
    }
}

#[gpui_kit::test]
async fn the_focus_follows_the_labels_into_the_small_layout_and_back(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(1, cx);
    window.press("tab down", cx);

    recorder.resize(SMALL, cx);
    let picker = window.focused(cx).unwrap();
    assert_eq!(picker.role(), Some(Role::ComboBox));
    assert_eq!(picker.label(), Some("Label"));
    assert!(window.reads("Mouse, 0 of 10, 0 takes", cx));

    recorder.resize(FULL, cx);
    let label = "Mouse, 0 of 10 minutes, 0 takes";
    assert_eq!(recorder.focused_name(cx), label);
    window.press("tab", cx);
    assert_eq!(recorder.focused_name(cx), "Start recording");
}

#[gpui_kit::test]
async fn the_picker_of_the_small_layout_chooses_a_label(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(30, cx);
    window.press("tab enter down enter", cx);
    assert!(window.reads("Mouse, 0 of 10, 0 takes", cx));

    window.tab_to("Keep the last 15 seconds", cx);
    window.press("enter", cx);
    recorder.hear_seconds(1, cx);

    let files = recorder.files();
    assert!(files[0].starts_with("mouse_"), "{files:?}");
    assert!(window.reads("Mouse, 0:15", cx));
    assert!(window.find("Undo, delete the last take", cx).is_some());
}

#[gpui_kit::test]
async fn a_click_on_the_open_picker_stays_out_of_the_memory(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    recorder.hear_seconds(20, cx);
    recorder.click("Label", cx);
    recorder.hear_seconds(8, cx);
    let room = recorder.center_of("Room, 0 of 5, 0 takes", cx);
    recorder.click_for(room, METER_FRAME, cx);
    recorder.hear_seconds(8, cx);

    recorder.click("Keep the last 15 seconds", cx);
    recorder.hear_seconds(1, cx);

    let files = recorder.files();
    assert!(files[0].starts_with("room_"), "{files:?}");
    // From the margin after one click to the margin before the next.
    assert_eq!(recorder.saved_seconds(), 6.0);
}

#[gpui_kit::test]
async fn nothing_changes_its_place_when_a_take_starts_and_ends(cx: &mut TestAppContext) {
    for (height, names) in [
        (FULL, &["Level", "Typing, 0 of 15 minutes, 0 takes"][..]),
        (SMALL, &["Level"][..]),
    ] {
        let recorder = TestRecorder::open(height, cx).await;
        let window = &recorder.window;
        recorder.hear_seconds(2, cx);
        let places = |record: &str, cx: &mut TestAppContext| {
            let lengths = [
                "Keep the last 15 seconds",
                "Keep the last 5 minutes",
                record,
            ];
            let all = names.iter().chain(&lengths);
            all.map(|name| window.find(name, cx).unwrap().bounds())
                .collect::<Vec<_>>()
        };

        let before = places("Start recording", cx);
        window.tab_to("Start recording", cx);
        window.press("enter", cx);
        assert_eq!(places("Stop recording", cx), before, "getting ready");
        recorder.hear_seconds(3, cx);
        assert_eq!(places("Stop recording", cx), before, "recording");
        window.press("enter", cx);
        recorder.hear_seconds(1, cx);
        assert_eq!(places("Start recording", cx), before, "with a notice");
    }
}

#[gpui_kit::test]
async fn the_smallest_window_is_high_enough_for_its_content(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    recorder.hear_seconds(30, cx);
    recorder.window.tab_to("Keep the last 15 seconds", cx);
    recorder.window.press("enter", cx);
    recorder.hear_seconds(1, cx);

    let last = recorder.window.find_as(Role::Group, "Last take", cx);
    let bottom = last.unwrap().bounds().bottom();
    assert!(bottom <= px(SMALL), "{bottom}");
}

const UNDO: &str = "Undo, delete the last take";

/// Everything ends above the lower edge of the smallest window, and these texts are in it.
fn assert_all_fits(recorder: &TestRecorder, texts: &[&str], cx: &mut TestAppContext) {
    let window = &recorder.window;
    for text in texts {
        assert!(window.reads(text, cx), "nobody says {text}");
    }
    for name in texts.iter().chain(&[UNDO, "Last take"]) {
        if let Some(element) = window.find(name, cx) {
            let bottom = element.bounds().bottom();
            assert!(bottom <= px(SMALL), "{name} ends at {bottom}");
        }
    }
}

#[gpui_kit::test]
async fn a_notice_leaves_the_last_take_and_undo_in_the_small_window(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    let window = &recorder.window;
    recorder.hear_seconds(20, cx);
    recorder.hear_at(1.0, METER_FRAME, cx);
    recorder.hear_seconds(4, cx);
    recorder.click("Keep the last 15 seconds", cx);
    recorder.hear_seconds(1, cx);

    let loud = "Too loud in places. Lower the gain or move back.";
    let take = "Typing, 0:15, too loud in places";
    assert!(window.find(loud, cx).is_some());
    assert_all_fits(&recorder, &[loud, take], cx);
    assert!(!recorder.is_disabled(UNDO, cx));

    recorder.click("Keep the last minute", cx);
    let short = "Not saved. Only 0 s are new, and the training needs 5 s or more.";
    assert_all_fits(&recorder, &[short, take], cx);
    assert!(!recorder.is_disabled(UNDO, cx));

    recorder.hear_at(0.0, Duration::from_secs(4), cx);
    assert!(window.find("No sound", cx).is_some());
    assert!(!recorder.is_disabled(UNDO, cx));

    recorder.click(UNDO, cx);
    recorder.hear_at(0.0, Duration::from_secs(4), cx);
    assert!(recorder.files().is_empty());
    let silence = "sends only silence. Check whether it is muted.";
    assert_all_fits(&recorder, &[silence, "Deleted. Its sound is gone."], cx);
}

#[gpui_kit::test]
async fn a_refused_file_says_all_of_it_in_the_small_window(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    recorder.hear_seconds(30, cx);
    recorder.click("Keep the last 15 seconds", cx);
    recorder.hear_seconds(10, cx);
    let typing = recorder.folder.path().join("typing");
    let take = typing.join(&recorder.files()[0]);
    fs::remove_file(&take).unwrap();
    fs::create_dir(&take).unwrap();

    recorder.click(UNDO, cx);
    recorder.hear_seconds(1, cx);
    let undone = "Could not delete it. Close the program that has it open, then press Undo again.";
    assert_all_fits(&recorder, &[undone, "Typing, 0:15"], cx);
    assert!(!recorder.is_disabled(UNDO, cx));

    fs::remove_dir_all(&typing).unwrap();
    fs::write(&typing, b"a file where the folder should be").unwrap();

    recorder.click("Keep the last 15 seconds", cx);
    recorder.hear_seconds(1, cx);
    let kept = "Not saved. Check the folder, then press again. The sound is still in memory.";
    assert_all_fits(&recorder, &[kept, "Typing, 0:15"], cx);

    recorder.click("Start recording", cx);
    recorder.hear_seconds(1, cx);
    let started = "Not saved. Check the folder and its free space, then press Start again.";
    assert_all_fits(&recorder, &[started, "Typing, 0:15"], cx);
}

#[gpui_kit::test]
async fn a_microphone_that_leaves_a_take_does_not_hide_it(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    recorder.hear_seconds(2, cx);
    recorder.click("Start recording", cx);
    recorder.hear_seconds(20, cx);
    recorder.microphones.unplug();
    recorder.window.wait(STATUS_SETTLE + METER_FRAME * 2, cx);

    let left = format!("{MICROPHONE} went away, so the take ended there.");
    assert_all_fits(&recorder, &[&left, "Typing, 0:18"], cx);
    recorder.click(UNDO, cx);
    recorder.window.wait(METER_FRAME, cx);
    assert!(recorder.files().is_empty());
}

#[gpui_kit::test]
async fn the_labels_are_those_of_the_design(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(FULL, cx).await;
    recorder.hear_seconds(1, cx);

    let names = recorder.window.labels_of(Role::RadioButton, cx);
    let starts_with = |(name, label): (&String, &str)| name.starts_with(&format!("{label}, "));
    assert_eq!(names.len(), LABELS.len());
    assert!(names.iter().zip(LABELS).all(starts_with), "{names:?}");
    assert_eq!(
        recorder.window.labels_of(Role::Heading, cx),
        ["Label", "Last take"]
    );
    let groups = recorder.window.labels_of(Role::Group, cx);
    assert_eq!(groups, ["Label", "Record", "Last take"]);
}

#[gpui_kit::test]
async fn closing_the_window_saves_the_take_that_runs(cx: &mut TestAppContext) {
    let recorder = TestRecorder::open(SMALL, cx).await;
    recorder.hear_seconds(1, cx);
    recorder.window.tab_to("Start recording", cx);
    recorder.window.press("enter", cx);
    recorder.hear_seconds(20, cx);

    recorder
        .window
        .with_window(cx, |window, _| window.remove_window());

    assert_eq!(recorder.files(), ["typing_2026-12-27_12-00-02.wav"]);
}
