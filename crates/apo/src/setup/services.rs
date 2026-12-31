use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE,
};
use windows::Win32::System::Services::{
    ControlService, ENUM_SERVICE_STATUSW, EnumDependentServicesW, OpenSCManagerW, OpenServiceW,
    QueryServiceStatus, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_ACTIVE, SERVICE_CONTROL_STOP,
    SERVICE_ENUMERATE_DEPENDENTS, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, StartServiceW,
};
use windows::core::{Error, HSTRING, Owned, PCWSTR};

use crate::setup::error::{Reason, failed};

/// We never stop this one: `midisrv` has to stop first, and just started it won't for a while.
const ENDPOINT_SERVICE: &str = "AudioEndpointBuilder";
const AUDIO_SERVICE: &str = "Audiosrv";
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);

pub(super) fn check_running() -> Result<(), Reason> {
    let manager = open_manager()?;
    for name in [ENDPOINT_SERVICE, AUDIO_SERVICE] {
        let service = open(&manager, name, SERVICE_QUERY_STATUS)?;
        if state(&service, name)? != SERVICE_RUNNING {
            return Err(Reason::ServiceStuck(name.to_owned(), "run"));
        }
    }

    Ok(())
}

/// The audio services while they are down. They start again when this is dropped.
pub(super) struct StoppedAudio {
    /// In the order they stopped, so they start backwards.
    names: Vec<String>,
}

impl StoppedAudio {
    /// Stops the audio service and what depends on it. `note` hears their names before that.
    pub(super) fn stop(note: impl FnOnce(&[String]) -> Result<(), Reason>) -> Result<Self, Reason> {
        let manager = open_manager()?;
        let names = names_to_stop(|name| {
            let service = open(&manager, name, SERVICE_ENUMERATE_DEPENDENTS)?;
            running_dependents(&service)
                .map_err(failed("listing the services that need the audio service"))
        })?;
        note(&names)?;

        let stopped = Self { names };
        for name in &stopped.names {
            stop_one(&manager, name)?;
        }

        Ok(stopped)
    }

    /// Starts them, and `others` that a dead run stopped. Returns those that refuse.
    pub(super) fn start(mut self, others: Vec<String>) -> Result<Vec<String>, Reason> {
        let mut names = std::mem::take(&mut self.names);
        for name in others {
            if !names.contains(&name) {
                names.push(name);
            }
        }

        start(&names)
    }
}

impl Drop for StoppedAudio {
    fn drop(&mut self) {
        if !self.names.is_empty() {
            // Nobody is left to hear about a failure, and the next run starts them again.
            let _ = start(&self.names);
        }
    }
}

fn names_to_stop(
    dependents_of: impl FnOnce(&str) -> Result<Vec<String>, Reason>,
) -> Result<Vec<String>, Reason> {
    let mut names = dependents_of(AUDIO_SERVICE)?;
    names.push(AUDIO_SERVICE.to_owned());

    Ok(names)
}

/// Starts these and both audio services, and returns those that refuse. A running one is fine.
pub(super) fn start(stopped: &[String]) -> Result<Vec<String>, Reason> {
    let manager = open_manager()?;

    start_each(stopped, |name| start_one(&manager, name))
}

fn start_each(
    stopped: &[String],
    mut start_one: impl FnMut(&str) -> Result<(), Reason>,
) -> Result<Vec<String>, Reason> {
    for name in [ENDPOINT_SERVICE, AUDIO_SERVICE] {
        start_one(name)?;
    }

    // Sound works without the others, so one that refuses doesn't stop the rest.
    let backwards = stopped.iter().rev().cloned();
    Ok(backwards.filter(|name| start_one(name).is_err()).collect())
}

fn open_manager() -> Result<Owned<SC_HANDLE>, Reason> {
    // SAFETY: no names means this PC and its only database.
    let manager = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(failed("opening the list of services"))?;

    // SAFETY: the call succeeded, so the handle is ours to close.
    Ok(unsafe { Owned::new(manager) })
}

fn open(manager: &SC_HANDLE, name: &str, rights: u32) -> Result<Owned<SC_HANDLE>, Reason> {
    // SAFETY: the manager is open, and the name outlives the call.
    let service = unsafe { OpenServiceW(*manager, &HSTRING::from(name), rights) }
        .map_err(failed(format!("opening the service {name}")))?;

    // SAFETY: the call succeeded, so the handle is ours to close.
    Ok(unsafe { Owned::new(service) })
}

fn state(service: &SC_HANDLE, name: &str) -> Result<SERVICE_STATUS_CURRENT_STATE, Reason> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the service is open for this, and the result outlives the call.
    unsafe { QueryServiceStatus(*service, &mut status) }.map_err(failed(format!(
        "asking for the state of the service {name}"
    )))?;

    Ok(status.dwCurrentState)
}

/// Windows lists them in the order they have to stop.
fn running_dependents(service: &SC_HANDLE) -> Result<Vec<String>, Error> {
    let mut entries: Vec<ENUM_SERVICE_STATUSW> = Vec::new();
    loop {
        let (mut needed_bytes, mut count) = (0, 0);
        let entry_bytes = size_of::<ENUM_SERVICE_STATUSW>();
        // SAFETY: the buffer is as long as we say, and both results outlive the call.
        let result = unsafe {
            EnumDependentServicesW(
                *service,
                SERVICE_ACTIVE,
                Some(entries.as_mut_ptr()),
                (entries.len() * entry_bytes) as u32,
                &mut needed_bytes,
                &mut count,
            )
        };
        match result {
            Err(error) if error.code() == ERROR_MORE_DATA.to_hresult() => {
                // The names sit behind the entries, so this is more than the count alone.
                let entry_count = (needed_bytes as usize).div_ceil(entry_bytes);
                entries.resize(entry_count, ENUM_SERVICE_STATUSW::default());
            }
            result => {
                result?;
                let name = |entry: &ENUM_SERVICE_STATUSW| {
                    // SAFETY: Windows put a string that ends in a null into our buffer.
                    String::from_utf16_lossy(unsafe { entry.lpServiceName.as_wide() })
                };
                return Ok(entries[..count as usize].iter().map(name).collect());
            }
        }
    }
}

fn stop_one(manager: &SC_HANDLE, name: &str) -> Result<(), Reason> {
    let service = open(manager, name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    wait_until_settled(&service, name)?;
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the service is open for this, and the result outlives the call.
    match unsafe { ControlService(*service, SERVICE_CONTROL_STOP, &mut status) } {
        Err(error) if error.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() => return Ok(()),
        result => result.map_err(failed(format!("stopping the service {name}")))?,
    }

    wait_for(&service, name, SERVICE_STOPPED, "stop")
}

fn start_one(manager: &SC_HANDLE, name: &str) -> Result<(), Reason> {
    let service = open(manager, name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    wait_until_settled(&service, name)?;
    // SAFETY: the service is open for this, and it takes no arguments.
    match unsafe { StartServiceW(*service, None) } {
        Err(error) if error.code() == ERROR_SERVICE_ALREADY_RUNNING.to_hresult() => {}
        result => result.map_err(failed::<Error>(format!("starting the service {name}")))?,
    }

    wait_for(&service, name, SERVICE_RUNNING, "start")
}

/// A service on its way up or down takes no orders, and a run that died may have left one there.
fn wait_until_settled(service: &SC_HANDLE, name: &str) -> Result<(), Reason> {
    let is_settled = || {
        let state = state(service, name)?;
        Ok(state != SERVICE_START_PENDING && state != SERVICE_STOP_PENDING)
    };
    if !wait_until(PATIENCE, is_settled)? {
        return Err(Reason::ServiceStuck(name.to_owned(), "settle"));
    }

    Ok(())
}

fn wait_for(
    service: &SC_HANDLE,
    name: &str,
    wanted: SERVICE_STATUS_CURRENT_STATE,
    verb: &'static str,
) -> Result<(), Reason> {
    let has_arrived = || Ok(state(service, name)? == wanted);
    if !wait_until(PATIENCE, has_arrived)? {
        return Err(Reason::ServiceStuck(name.to_owned(), verb));
    }

    Ok(())
}

/// Asks again and again. Returns false when the time is up.
pub(super) fn wait_until(
    patience: Duration,
    mut is_done: impl FnMut() -> Result<bool, Reason>,
) -> Result<bool, Reason> {
    let start = Instant::now();
    while !is_done()? {
        if start.elapsed() > patience {
            return Ok(false);
        }
        thread::sleep(POLL);
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::access::tests::as_normal_user;

    #[test]
    fn a_normal_user_can_ask_if_the_audio_services_run() {
        as_normal_user(|| {
            let answer = check_running();
            let is_answer = matches!(answer, Ok(()) | Err(Reason::ServiceStuck(..)));
            assert!(is_answer, "{answer:?}");
        });
    }

    #[test]
    fn only_the_audio_service_and_what_needs_it_are_stopped() {
        let names = names_to_stop(|name| {
            let dependents: &[&str] = match name {
                AUDIO_SERVICE => &["one"],
                _ => &["one", AUDIO_SERVICE, "midisrv"],
            };
            Ok(dependents.iter().map(|name| name.to_string()).collect())
        });

        assert_eq!(names.unwrap(), ["one", AUDIO_SERVICE]);
    }

    #[test]
    fn a_service_that_refuses_is_named_and_the_others_still_start() {
        let stopped = ["one", "midisrv", "two"].map(str::to_owned);
        let mut started = Vec::new();
        let mut start_but = |refused: &str| {
            started.clear();
            start_each(&stopped, |name| {
                started.push(name.to_owned());
                if name == refused {
                    return Err(Reason::ServiceStuck(name.to_owned(), "start"));
                }

                Ok(())
            })
        };
        assert_eq!(start_but("nobody").unwrap(), [""; 0]);
        assert!(start_but(AUDIO_SERVICE).is_err());
        assert_eq!(start_but("midisrv").unwrap(), ["midisrv"]);

        let all = [ENDPOINT_SERVICE, AUDIO_SERVICE, "two", "midisrv", "one"];
        assert_eq!(started, all);
    }
}
