use gpui_kit::*;
use mic_settings_devices::{CaptureDevice, DeviceId, DeviceWatcher, list_capture_devices};
use mic_settings_dsp::ChainParams;
use tracing::warn;

use crate::ui::model::{AskedIn, Model, ProfileJob, ProfileName, StatusAction, Step};
use crate::ui::tokens::METER_FRAME;

/// We looked at the host. The levels need every look, because they also fall and rest.
pub struct Looked;

/// A button outside the setup section asks for one of its questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupAsked {
    Repair,
    MoveHere,
}

/// Where the list of microphones comes from.
pub enum MicrophoneSource {
    System,
    Fixed(Vec<CaptureDevice>),
}

/// The model as an entity: it adds the timers, the disk and the redraws.
pub struct ViewModel {
    model: Model,
    /// Runs only while the window is visible.
    looking: Option<Task<()>>,
    saving: Option<Task<()>>,
    /// Asks the system how the setup stands.
    reading_setup: Option<Task<()>>,
    /// The next errand of the GPU helper.
    helping: Option<Task<()>>,
    _watching: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Looked> for ViewModel {}
impl EventEmitter<SetupAsked> for ViewModel {}

impl ViewModel {
    pub fn new(
        mut model: Model,
        microphones: MicrophoneSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let watching = match microphones {
            MicrophoneSource::System => Some(watch_microphones(cx)),
            MicrophoneSource::Fixed(devices) => {
                model.list_microphones(devices, cx.background_executor().now());
                None
            }
        };
        let subscriptions = [
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                this.follow_visibility(visibility, cx);
            }),
            cx.on_release(|this, _| this.finish_now()),
            cx.on_app_quit(|this, _| {
                this.finish_now();
                async {}
            }),
        ];

        let mut view_model = Self {
            model,
            looking: None,
            saving: None,
            reading_setup: None,
            helping: None,
            _watching: watching,
            _subscriptions: subscriptions,
        };
        view_model.follow_visibility(window.visibility(), cx);
        // The last window may have closed before a save worked.
        view_model.plan_save(cx);

        view_model
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Every control changes the sound through this one door.
    pub fn change(&mut self, edit: impl FnOnce(&mut ChainParams), cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if let Err(error) = self.model.change(edit, now) {
            warn!("a change was refused: {error:#}");
        }
        self.after_change(cx);
    }

    pub fn pick_microphone(&mut self, id: &DeviceId, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.model.pick_microphone(id, now);
        self.after_change(cx);
    }

    pub fn load_profile(&mut self, name: ProfileName, cx: &mut Context<Self>) {
        let job = self.model.load_profile(name);
        self.run_profile_job(job, cx);
    }

    pub fn save_profile(&mut self, name: String, cx: &mut Context<Self>) {
        let job = self.model.save_profile(name);
        self.run_profile_job(job, cx);
    }

    pub fn list_profiles(&mut self, cx: &mut Context<Self>) {
        let job = self.model.list_profiles();
        self.run_profile_job(job, cx);
    }

    pub fn press_recorder(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.model.press_recorder(now);
        cx.notify();
    }

    pub fn switch_monitor(&mut self, is_on: bool, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.model.switch_monitor(is_on, now);
        cx.notify();
    }

    pub fn start_step(&mut self, step: Step, asked_in: AskedIn, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        // The step starts the sound with what is on disk.
        if let Some(job) = self.model.take_save() {
            self.model.saved(job.run(), now);
        }
        self.model.start_step(step, asked_in, now);
        self.after_change(cx);
    }

    pub fn list_microphones(&mut self, devices: Vec<CaptureDevice>, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.model.list_microphones(devices, now);
        self.after_change(cx);
    }

    pub fn act(&mut self, action: StatusAction, cx: &mut Context<Self>) {
        match action {
            StatusAction::Repair => cx.emit(SetupAsked::Repair),
            StatusAction::MoveHere => cx.emit(SetupAsked::MoveHere),
            StatusAction::OpenSoundSettings => cx.open_url("ms-settings:sound"),
            StatusAction::Copy(command) => {
                cx.write_to_clipboard(ClipboardItem::new_string(command.text().to_owned()));
            }
            StatusAction::RestoreSettings => {
                let now = cx.background_executor().now();
                if let Err(error) = self.model.restore_settings(now) {
                    warn!("{error:#}");
                }
                self.after_change(cx);
            }
        }
    }

    /// Detached, so a second choice doesn't stop a file halfway.
    fn run_profile_job(&mut self, job: ProfileJob, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let answer = cx.background_spawn(async move { job.run() }).await;
            this.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                if let Err(error) = this.model.profile_answered(answer, now) {
                    warn!("a profile was refused: {error:#}");
                }
                this.after_change(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn after_change(&mut self, cx: &mut Context<Self>) {
        self.plan_save(cx);
        self.plan_helper(cx);
        cx.notify();
    }

    fn follow_visibility(&mut self, visibility: WindowVisibility, cx: &mut Context<Self>) {
        self.looking = visibility.is_visible().then(|| {
            cx.spawn(async move |this, cx| {
                while this.update(cx, |this, cx| this.look(cx)).is_ok() {
                    cx.background_executor().timer(METER_FRAME).await;
                }
            })
        });
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let page_changed = self.model.look(now);
        if let Some(job) = self.model.take_setup_read(now) {
            self.reading_setup = Some(cx.spawn(async move |this, cx| {
                let answer = cx.background_spawn(async move { job.run() }).await;
                this.update(cx, |this, cx| {
                    this.model
                        .setup_read(answer, cx.background_executor().now());
                    cx.notify();
                })
                .ok();
            }));
        }
        self.plan_helper(cx);
        cx.emit(Looked);
        if page_changed {
            cx.notify();
        }
    }

    /// Starts the wait again, so a slider is saved once and not at every step.
    fn plan_save(&mut self, cx: &mut Context<Self>) {
        let Some(due_at) = self.model.save_due_at() else {
            return;
        };

        let wait = due_at.saturating_duration_since(cx.background_executor().now());
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let Ok(Some(job)) = this.update(cx, |this, _| this.model.take_save()) else {
                return;
            };
            let result = cx.background_spawn(async move { job.run() }).await;
            this.update(cx, |this, cx| {
                this.model.saved(result, cx.background_executor().now());
                this.after_change(cx);
            })
            .ok();
        }));
    }

    /// Never while an errand runs, so a new plan can't drop its answer.
    fn plan_helper(&mut self, cx: &mut Context<Self>) {
        let Some(due_at) = self.model.helper_due_at() else {
            return;
        };

        let wait = due_at.saturating_duration_since(cx.background_executor().now());
        self.helping = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let job = this.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                this.model.take_helper_job(now)
            });
            let Ok(Some(job)) = job else {
                return;
            };
            let answer = cx.background_spawn(async move { job.run() }).await;
            this.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                this.model.helper_answered(answer, now);
                this.after_change(cx);
            })
            .ok();
        }));
    }

    /// The window closes, and a timer wouldn't run any more.
    fn finish_now(&mut self) {
        if let Some(job) = self.model.take_save()
            && let Err(error) = job.run()
        {
            let error = anyhow::Error::from(error);
            warn!("the last change is not saved: {error:#}");
        }
        if let Some(job) = self.model.take_last_helper_job() {
            job.run();
        }
    }
}

fn watch_microphones(cx: &mut Context<ViewModel>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let (changed, changes) = async_channel::bounded(1);
        let watcher = cx
            .background_spawn(async move {
                DeviceWatcher::start(move |_| {
                    // A full channel already makes us list the microphones once more.
                    let _ = changed.try_send(());
                })
            })
            .await;
        if let Err(error) = &watcher {
            warn!("new microphones will not show up: {error}");
        }

        loop {
            let listed = cx.background_spawn(async { list_capture_devices() }).await;
            let updated = match listed {
                Ok(devices) => this.update(cx, |this, cx| this.list_microphones(devices, cx)),
                Err(error) => {
                    warn!("could not list the microphones: {error}");
                    Ok(())
                }
            };
            if updated.is_err() || changes.recv().await.is_err() {
                return;
            }
        }
    })
}
