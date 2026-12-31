use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use pipewire::loop_::Timeout;

use crate::pw::graph::changes;
use crate::pw::session::{Purpose, Session, new_main_loop};
use crate::pw::stop_signal::StopSignal;
use crate::{DeviceError, DeviceEvent};

/// How often we try to reach a PipeWire that went away.
const RETRY_PERIOD: Duration = Duration::from_secs(1);

/// Reports changes to the microphones until it is dropped.
#[derive(Debug)]
pub struct DeviceWatcher {
    stop: Arc<StopSignal>,
}

impl DeviceWatcher {
    /// Calls `on_event` on a thread of our own, so it may block and drop the watcher.
    pub fn start(on_event: impl Fn(DeviceEvent) + Send + 'static) -> Result<Self, DeviceError> {
        let stop = Arc::new(StopSignal::new()?);
        let on_thread = Arc::clone(&stop);
        let (opened, opening) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("device watcher".to_owned())
            .spawn(move || {
                let result = watch(&on_thread, &opened, on_event);
                // The caller is gone once it worked, and hears of a failure here.
                let _ = opened.try_send(result);
            })
            .map_err(|error| DeviceError::System {
                action: "starting the device watcher",
                code: error.raw_os_error().unwrap_or_default(),
            })?;
        opening.recv().unwrap_or(Err(DeviceError::Crashed))?;

        Ok(Self { stop })
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.stop.signal();
    }
}

fn watch(
    stop: &StopSignal,
    opened: &SyncSender<Result<(), DeviceError>>,
    on_event: impl Fn(DeviceEvent),
) -> Result<(), DeviceError> {
    let main_loop = new_main_loop()?;
    let _wake = stop.wake(main_loop.loop_());
    let mut session = Some(Session::open(&main_loop, Purpose::Devices)?);
    let microphones = |session: &Option<Session>| {
        let graph = session.as_ref().map(Session::graph);
        graph.map(|graph| graph.microphones()).unwrap_or_default()
    };
    let mut known = microphones(&session);
    let _ = opened.try_send(Ok(()));

    while !stop.is_set() {
        match &mut session {
            Some(open) => {
                if open.wait(Timeout::Infinite).is_err() {
                    session = None;
                }
            }
            None => {
                main_loop.loop_().iterate(Timeout::Finite(RETRY_PERIOD));
                // It fails as long as PipeWire isn't back, and then we try again.
                session = Session::open(&main_loop, Purpose::Devices).ok();
            }
        }

        let now = microphones(&session);
        for event in changes(&known, &now) {
            if stop.is_set() {
                return Ok(());
            }
            on_event(event);
        }
        known = now;
    }

    Ok(())
}
