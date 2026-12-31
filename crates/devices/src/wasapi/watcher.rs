use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, PKEY_AudioEngine_DeviceFormat, eCapture, eConsole,
};
use windows::core::{PCWSTR, implement};

use crate::wasapi::com::{Com, failed};
use crate::wasapi::endpoint::{device_state, enumerator, is_capture_endpoint};
use crate::{DeviceError, DeviceEvent, DeviceId};

/// A restart of the audio service removes and adds every endpoint in one burst.
const WAITING_EVENTS: usize = 256;

/// Reports changes to the microphones until it is dropped.
#[derive(Debug)]
pub struct DeviceWatcher {
    notices: Notices,
}

impl DeviceWatcher {
    /// Calls `on_event` on a thread of our own, so it may block and drop the watcher.
    pub fn start(on_event: impl Fn(DeviceEvent) + Send + 'static) -> Result<Self, DeviceError> {
        let (notices, waiting) = Notices::new();
        let from_system = notices.clone();
        let (registered, registration) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("device watcher".to_owned())
            .spawn(move || {
                let result = watch(from_system, &waiting, &registered, on_event);
                // The caller is gone once the registration worked, and hears of a failure here.
                let _ = registered.try_send(result);
            })
            .map_err(|error| DeviceError::System {
                action: "starting the device watcher",
                code: error.raw_os_error().unwrap_or_default(),
            })?;
        registration.recv().unwrap_or(Err(DeviceError::Crashed))?;

        Ok(Self { notices })
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.notices.close();
    }
}

fn watch(
    notices: Notices,
    waiting: &Receiver<Option<DeviceEvent>>,
    registered: &SyncSender<Result<(), DeviceError>>,
    on_event: impl Fn(DeviceEvent),
) -> Result<(), DeviceError> {
    let _com = Com::enter()?;
    let registration = Registration::new(notices.clone())?;
    let _ = registered.try_send(Ok(()));

    deliver(waiting, &notices, |event| {
        if registration.is_about_a_microphone(&event) {
            on_event(event);
        }
    });

    Ok(())
}

fn deliver(
    waiting: &Receiver<Option<DeviceEvent>>,
    notices: &Notices,
    on_event: impl Fn(DeviceEvent),
) {
    while let Ok(notice) = waiting.recv() {
        if notices.is_closed.load(Ordering::Acquire) {
            return;
        }

        if let Some(event) = notice {
            on_event(event);
        }
        if notices.has_missed.swap(false, Ordering::AcqRel) {
            on_event(DeviceEvent::Missed);
        }
    }
}

/// The way from the system's thread, which must never wait for us, to our own.
#[derive(Clone, Debug)]
struct Notices {
    sender: SyncSender<Option<DeviceEvent>>,
    has_missed: Arc<AtomicBool>,
    is_closed: Arc<AtomicBool>,
}

impl Notices {
    fn new() -> (Self, Receiver<Option<DeviceEvent>>) {
        let (sender, waiting) = mpsc::sync_channel(WAITING_EVENTS);
        let notices = Self {
            sender,
            has_missed: Arc::default(),
            is_closed: Arc::default(),
        };

        (notices, waiting)
    }

    fn send(&self, event: DeviceEvent) {
        if self.sender.try_send(Some(event)).is_err() {
            self.has_missed.store(true, Ordering::Release);
        }
    }

    fn close(&self) {
        self.is_closed.store(true, Ordering::Release);
        // A full channel is fine, the thread sees the flag after the event it takes next.
        let _ = self.sender.try_send(None);
    }
}

struct Registration {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Registration {
    fn new(notices: Notices) -> Result<Self, DeviceError> {
        let enumerator = enumerator()?;
        let client = IMMNotificationClient::from(NotificationClient { notices });
        // SAFETY: both are live COM objects, and 'Self' keeps them until it unregisters.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
            .map_err(failed("subscribing to device changes"))?;

        Ok(Self { enumerator, client })
    }

    fn is_about_a_microphone(&self, event: &DeviceEvent) -> bool {
        match event {
            DeviceEvent::Added(id)
            | DeviceEvent::StateChanged(id, _)
            | DeviceEvent::FormatChanged(id)
            // A device that is already gone can't tell its side, so we pass it on.
            | DeviceEvent::Removed(id) => is_capture_endpoint(&self.enumerator, id).unwrap_or(true),
            DeviceEvent::DefaultChanged(_) | DeviceEvent::Missed => true,
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: this is the client that 'new' registered on this enumerator.
        let result = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
        debug_assert!(result.is_ok(), "a registered client can be unregistered");
    }
}

#[implement(IMMNotificationClient)]
struct NotificationClient {
    notices: Notices,
}

impl IMMNotificationClient_Impl for NotificationClient_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        if let Some(id) = device_id(id) {
            self.notices
                .send(DeviceEvent::StateChanged(id, device_state(state)));
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, id: &PCWSTR) -> windows::core::Result<()> {
        if let Some(id) = device_id(id) {
            self.notices.send(DeviceEvent::Added(id));
        }
        Ok(())
    }

    fn OnDeviceRemoved(&self, id: &PCWSTR) -> windows::core::Result<()> {
        if let Some(id) = device_id(id) {
            self.notices.send(DeviceEvent::Removed(id));
        }
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        id: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eCapture && role == eConsole {
            self.notices
                .send(DeviceEvent::DefaultChanged(device_id(id)));
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, id: &PCWSTR, key: &PROPERTYKEY) -> windows::core::Result<()> {
        if *key == PKEY_AudioEngine_DeviceFormat
            && let Some(id) = device_id(id)
        {
            self.notices.send(DeviceEvent::FormatChanged(id));
        }
        Ok(())
    }
}

/// The system passes no ID when the last default device went away.
fn device_id(id: &PCWSTR) -> Option<DeviceId> {
    if id.is_null() {
        return None;
    }

    // SAFETY: the system passes a string that ends in a null and outlives the callback.
    let id = unsafe { id.as_wide() };
    Some(DeviceId::new(String::from_utf16_lossy(id)))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use windows::Win32::Media::Audio::{
        DEVICE_STATE_NOTPRESENT, PKEY_AudioEndpoint_FormFactor, eCommunications, eRender,
    };
    use windows::core::w;

    use super::*;
    use crate::DeviceState;

    fn take_events(
        notices: &Notices,
        waiting: &Receiver<Option<DeviceEvent>>,
        count: usize,
    ) -> Vec<DeviceEvent> {
        let events = RefCell::new(Vec::new());
        deliver(waiting, notices, |event| {
            events.borrow_mut().push(event);
            if events.borrow().len() == count {
                notices.close();
            }
        });

        events.into_inner()
    }

    #[test]
    fn every_notification_of_the_system_becomes_an_event() {
        let (notices, waiting) = Notices::new();
        let client = IMMNotificationClient::from(NotificationClient { notices: notices.clone() });
        let id = w!("{0.0.1.00000000}.{mic}");

        // SAFETY: the client is a live COM object, and every string is a constant.
        unsafe {
            client.OnDeviceAdded(id).unwrap();
            client
                .OnDeviceStateChanged(id, DEVICE_STATE_NOTPRESENT)
                .unwrap();
            client
                .OnPropertyValueChanged(id, PKEY_AudioEngine_DeviceFormat)
                .unwrap();
            client
                .OnDefaultDeviceChanged(eCapture, eConsole, id)
                .unwrap();
            client
                .OnDefaultDeviceChanged(eCapture, eConsole, PCWSTR::null())
                .unwrap();
            client.OnDeviceRemoved(id).unwrap();
        }

        let id = DeviceId::new("{0.0.1.00000000}.{mic}");
        assert_eq!(
            take_events(&notices, &waiting, 6),
            [
                DeviceEvent::Added(id.clone()),
                DeviceEvent::StateChanged(id.clone(), DeviceState::Absent),
                DeviceEvent::FormatChanged(id.clone()),
                DeviceEvent::DefaultChanged(Some(id.clone())),
                DeviceEvent::DefaultChanged(None),
                DeviceEvent::Removed(id),
            ]
        );
    }

    #[test]
    fn changes_nobody_asked_for_are_left_out() {
        let (notices, waiting) = Notices::new();
        let client = IMMNotificationClient::from(NotificationClient { notices: notices.clone() });
        let id = w!("any");

        // SAFETY: the client is a live COM object, and every string is a constant.
        unsafe {
            client
                .OnDefaultDeviceChanged(eRender, eConsole, id)
                .unwrap();
            client
                .OnDefaultDeviceChanged(eCapture, eCommunications, id)
                .unwrap();
            client
                .OnPropertyValueChanged(id, PKEY_AudioEndpoint_FormFactor)
                .unwrap();
            client.OnDeviceAdded(id).unwrap();
        }

        assert_eq!(
            take_events(&notices, &waiting, 1),
            [DeviceEvent::Added(DeviceId::new("any"))]
        );
    }

    #[test]
    fn a_flood_never_blocks_the_system_and_is_reported_as_missed() {
        let (notices, waiting) = Notices::new();
        for _ in 0..WAITING_EVENTS + 10 {
            notices.send(DeviceEvent::Added(DeviceId::new("any")));
        }

        let events = take_events(&notices, &waiting, WAITING_EVENTS + 1);
        let missed = events
            .iter()
            .filter(|event| **event == DeviceEvent::Missed)
            .count();
        assert_eq!(missed, 1);
    }

    #[test]
    #[ignore = "needs a running audio service"]
    fn a_dropped_watcher_ends_its_thread() {
        let (alive, thread_ended) = mpsc::channel::<()>();
        let watcher = DeviceWatcher::start(move |_| {
            let _ = &alive;
        })
        .unwrap();
        drop(watcher);

        // The callback owns the only sender, so a hang-up means that the thread let go of it.
        assert_eq!(
            thread_ended.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
