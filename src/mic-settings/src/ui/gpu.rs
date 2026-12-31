use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::*;

use crate::ui::model::GpuState;
use crate::ui::reveal::reveal_section;
use crate::ui::section::section;
use crate::ui::switch_row::SwitchRow;
use crate::ui::view_model::ViewModel;

/// The one press that frees the GPU, and a line that says who does the work.
pub struct GpuSwitch {
    view_model: Entity<ViewModel>,
    focus_handle: FocusHandle,
    page: ScrollHandle,
    _subscription: Subscription,
}

impl GpuSwitch {
    pub fn new(view_model: Entity<ViewModel>, page: &ScrollHandle, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&view_model, |_, _, cx| cx.notify());

        Self {
            view_model,
            focus_handle: cx.focus_handle(),
            page: page.clone(),
            _subscription: subscription,
        }
    }
}

impl Render for GpuSwitch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.view_model.read(cx).model();
        let (gpu, controls) = (model.gpu(), model.controls());
        let is_here = gpu.state() != GpuState::NotHere;
        let is_disabled = !is_here || controls.are_disabled();
        let help = if is_here && is_disabled {
            controls.help("").into()
        } else {
            gpu.help()
        };
        let view_model = self.view_model.clone();
        let switch = SwitchRow::new("gpu-enabled", "Use the GPU", help)
            .warns(gpu.is_warning() && !is_disabled)
            .on(model.wants_gpu())
            .disabled(is_disabled)
            .track_focus(&self.focus_handle)
            .on_change(move |is_on, _, cx| {
                view_model.update(cx, |view_model, cx| {
                    view_model.change(|params| params.gpu_enabled = is_on, cx);
                });
            });

        section("gpu", "GPU", cx)
            .child(switch)
            .child(
                LiveRegion::new("gpu-spoken", gpu.spoken())
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(reveal_section(&[&self.focus_handle], &self.page))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Role, TestAppContext};
    use mic_settings_dsp::{Chain, ChainParams, FRAME_SAMPLES, NullRemover};
    use mic_settings_state::{Engine, GpuStatus, Settings, StateWriter};

    use crate::ui::model::HelperCall::{self, End, ForgetLogon, Start, StartAtLogon};
    use crate::ui::model::{Daemon, SetupReading, System};
    use crate::ui::test_page::{Given, StateFile, TestPage};
    use crate::ui::tokens::{
        GPU_FREE, GPU_START, HEARTBEAT_LOST, HELPER_ENDS, LOOK_AGAIN, METER_FRAME, SAVE_AFTER,
    };

    const NAME: &str = "Use the GPU";

    fn help(page: &TestPage, cx: &mut TestAppContext) -> String {
        let switch = page.find(NAME, cx).unwrap();
        switch.description().unwrap().to_owned()
    }

    #[gpui_kit::test]
    async fn the_switch_says_every_state_of_the_gpu(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        let mut host = Engine::open(Chain::new(Box::new(NullRemover)), &page.files.state);
        let report = host.report();
        let mut work = |looks: u128, cx: &mut TestAppContext| {
            for _ in 0..looks {
                host.process(&[0.1; FRAME_SAMPLES], &mut [0.0; FRAME_SAMPLES]);
                page.wait(METER_FRAME, cx);
            }
        };
        let looks_in = |time: std::time::Duration| time.as_millis() / METER_FRAME.as_millis() + 1;
        page.tab_to(NAME, cx);
        assert_eq!(help(&page, cx), "The GPU is free. The CPU does the work.");

        page.press("space", cx);
        assert!(page.params_in_block().gpu_enabled);
        assert!(help(&page, cx).starts_with("The GPU rests"));
        work(2, cx);
        assert!(help(&page, cx).starts_with("Starting on the GPU."));
        report.set_gpu_status(GpuStatus::Active);
        work(1, cx);
        assert!(help(&page, cx).starts_with("GPU in use."));
        report.set_gpu_status(GpuStatus::FellBackToCpu);
        work(1, cx);
        assert!(help(&page, cx).starts_with("The GPU stopped answering"));
        report.set_gpu_status(GpuStatus::Off);

        page.press("space space", cx);
        work(looks_in(GPU_START), cx);
        assert!(help(&page, cx).starts_with("mic-settings cannot use a GPU"));

        report.set_gpu_status(GpuStatus::Active);
        work(1, cx);
        page.press("enter", cx);
        assert!(!page.params_in_block().gpu_enabled);
        assert!(help(&page, cx).starts_with("Freeing the GPU."));
        work(looks_in(GPU_FREE), cx);
        assert!(help(&page, cx).starts_with("The GPU is not free yet."));
    }

    #[gpui_kit::test]
    async fn a_host_that_is_gone_does_not_hold_the_gpu(cx: &mut TestAppContext) {
        // One that stops writes that it's off, and one whose process was killed can't.
        for is_killed in [false, true] {
            let params = ChainParams { gpu_enabled: true, ..Default::default() };
            let page = TestPage::open(Given { params, ..Default::default() }, cx).await;
            let mut host = Engine::open(Chain::new(Box::new(NullRemover)), &page.files.state);
            host.report().set_gpu_status(GpuStatus::Active);
            for _ in 0..3 {
                host.process(&[0.1; FRAME_SAMPLES], &mut [0.0; FRAME_SAMPLES]);
                page.wait(METER_FRAME, cx);
            }
            assert!(help(&page, cx).starts_with("GPU in use."));
            let _killed = is_killed.then_some(host);
            page.wait(HEARTBEAT_LOST * 2, cx);

            page.tab_to(NAME, cx);
            page.press("space", cx);
            page.wait(GPU_FREE * 2, cx);
            let line = help(&page, cx);
            assert!(line.starts_with("The GPU is free."), "{is_killed}: {line}");
        }
    }

    const START_AFRESH: [HelperCall; 3] = [End, Start, StartAtLogon];

    #[gpui_kit::test]
    async fn the_switch_starts_a_helper_and_ends_it_after_half_a_second(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.wait(HELPER_ENDS * 2, cx);
        page.gpu.take_calls();

        page.tab_to(NAME, cx);
        page.press("space", cx);
        assert!(page.params_in_block().gpu_enabled);
        page.wait(HELPER_ENDS * 2, cx);
        assert_eq!(page.gpu.take_calls(), START_AFRESH);

        page.press("enter", cx);
        assert!(!page.params_in_block().gpu_enabled);
        assert!(help(&page, cx).starts_with("Freeing the GPU."));
        page.wait(HELPER_ENDS - METER_FRAME, cx);
        assert_eq!(page.gpu.take_calls(), [ForgetLogon]);
        page.wait(METER_FRAME, cx);
        assert_eq!(page.gpu.take_calls(), [End]);
        assert!(help(&page, cx).starts_with("The GPU is free."));
        let spoken = page.spoken("gpu-spoken", cx).unwrap();
        assert!(spoken.starts_with("The GPU is free."), "{spoken}");
    }

    #[gpui_kit::test]
    async fn a_second_press_in_the_half_second_starts_a_new_helper(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to(NAME, cx);
        page.press("space", cx);
        page.press("space", cx);
        page.wait(HELPER_ENDS / 2, cx);
        page.gpu.take_calls();

        page.press("space", cx);
        page.wait(HELPER_ENDS * 2, cx);

        assert!(page.params_in_block().gpu_enabled);
        assert_eq!(page.gpu.take_calls(), START_AFRESH);
    }

    #[gpui_kit::test]
    async fn a_window_that_closes_in_the_half_second_still_ends_the_helper(
        cx: &mut TestAppContext,
    ) {
        let params = ChainParams { gpu_enabled: true, ..Default::default() };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;
        page.tab_to(NAME, cx);
        page.press("space", cx);
        page.gpu.take_calls();

        page.with_window(cx, |window, _| window.remove_window());

        assert!(!page.params_in_block().gpu_enabled);
        assert_eq!(page.gpu.take_calls(), [ForgetLogon, End]);
    }

    #[gpui_kit::test]
    async fn a_window_that_closes_with_the_switch_on_leaves_the_helper_alone(
        cx: &mut TestAppContext,
    ) {
        let params = ChainParams { gpu_enabled: true, ..Default::default() };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;
        page.wait(HELPER_ENDS * 2, cx);
        page.gpu.take_calls();

        page.with_window(cx, |window, _| window.remove_window());

        assert!(page.gpu.take_calls().is_empty());
    }

    #[gpui_kit::test]
    async fn an_uninstall_in_a_terminal_turns_the_switch_off_and_it_stays_off(
        cx: &mut TestAppContext,
    ) {
        let params = ChainParams { gpu_enabled: true, ..Default::default() };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;
        page.wait(HELPER_ENDS * 2, cx);
        page.gpu.take_calls();

        let mut terminal = StateWriter::open(&page.files.state).unwrap();
        terminal.write_params(&ChainParams::default()).unwrap();
        page.wait(LOOK_AGAIN + SAVE_AFTER * 2, cx);

        assert_eq!(page.find(NAME, cx).unwrap().checked(), Some(false));
        assert_eq!(help(&page, cx), "The GPU is free. The CPU does the work.");
        assert_eq!(page.gpu.take_calls(), [ForgetLogon, End]);
        assert!(!page.params_in_block().gpu_enabled);
        assert!(!Settings::load(&page.files.settings).unwrap().gpu_enabled);
    }

    #[gpui_kit::test]
    async fn a_window_that_opens_with_the_switch_off_looks_for_a_helper_and_says_nothing(
        cx: &mut TestAppContext,
    ) {
        let page = TestPage::open(Given::default(), cx).await;
        for _ in 0..4 {
            assert_eq!(help(&page, cx), "The GPU is free. The CPU does the work.");
            page.wait(HELPER_ENDS / 2, cx);
        }
        assert_eq!(page.gpu.take_calls(), [ForgetLogon, End]);
        assert_eq!(page.spoken("gpu-spoken", cx).unwrap_or_default(), "");

        let page = TestPage::open(Given::default(), cx).await;
        page.gpu.refuse(End);
        page.wait(HELPER_ENDS * 2, cx);
        assert!(help(&page, cx).starts_with("The GPU is not free, because"));
    }

    #[gpui_kit::test]
    async fn a_window_that_opens_with_the_switch_on_starts_a_helper(cx: &mut TestAppContext) {
        let params = ChainParams { gpu_enabled: true, ..Default::default() };
        let page = TestPage::open(Given { params, ..Default::default() }, cx).await;

        page.wait(HELPER_ENDS * 2, cx);

        assert_eq!(page.gpu.take_calls(), [Start, StartAtLogon]);
        assert_eq!(page.find(NAME, cx).unwrap().checked(), Some(true));
    }

    #[gpui_kit::test]
    async fn what_windows_refuses_is_said_and_spoken(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.tab_to(NAME, cx);
        for (refused, keys, first_words) in [
            (Start, "space", "The GPU helper did not start"),
            (
                StartAtLogon,
                "space space",
                "Windows will not start the GPU helper",
            ),
            (End, "space", "The GPU is not free, because"),
        ] {
            page.gpu.allow_all();
            page.gpu.refuse(refused);
            page.press(keys, cx);
            page.wait(HELPER_ENDS * 2, cx);

            let line = help(&page, cx);
            assert!(line.contains(first_words), "{line}");
            let spoken = page.spoken("gpu-spoken", cx).unwrap();
            assert!(spoken.starts_with(first_words), "{spoken}");
        }
    }

    #[gpui_kit::test]
    async fn a_helper_of_another_copy_is_never_called_gone(cx: &mut TestAppContext) {
        let page = TestPage::open(Given::default(), cx).await;
        page.gpu.let_another_copy_run();
        page.tab_to(NAME, cx);
        page.press("space space", cx);
        page.wait(HELPER_ENDS * 2, cx);

        let line = help(&page, cx);
        assert!(line.contains("another copy of mic-settings"), "{line}");
        assert_eq!(page.spoken("gpu-spoken", cx).as_deref(), Some(&*line));
    }

    #[gpui_kit::test]
    async fn on_linux_the_switch_is_closed_and_says_why(cx: &mut TestAppContext) {
        let params = ChainParams { gpu_enabled: true, ..Default::default() };
        let given = Given {
            system: System::Linux,
            setup: SetupReading { daemon: Daemon::Running, ..Default::default() },
            params,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;
        page.wait(SAVE_AFTER, cx);

        let switch = page.find(NAME, cx).unwrap();
        assert_eq!(switch.disabled(), Some(true));
        assert_eq!(switch.checked(), Some(false));
        let reason = "mic-settings uses the GPU only on Windows. The CPU does the work.";
        assert_eq!(help(&page, cx), reason);
        page.tab_to("Live monitor", cx);
        page.press("tab", cx);
        assert_eq!(page.focused(cx).unwrap().label(), Some("Copy stop command"));
        assert!(page.gpu.take_calls().is_empty());
    }

    #[gpui_kit::test]
    async fn without_a_state_file_the_switch_is_closed(cx: &mut TestAppContext) {
        let given = Given {
            state_file: StateFile::Damaged,
            ..Default::default()
        };
        let page = TestPage::open(given, cx).await;

        let switch = page.find(NAME, cx).unwrap();
        assert_eq!(switch.role(), Some(Role::Switch));
        assert_eq!(switch.disabled(), Some(true));
        assert_eq!(help(&page, cx), "Changes cannot be saved right now.");
    }
}
