//! Hosts the sound chain on PipeWire.

#[cfg(test)]
mod allocation_count;
#[cfg(target_os = "linux")]
mod file_watch;
#[cfg(target_os = "linux")]
mod filter;
#[cfg(any(target_os = "linux", test))]
mod graph;
#[cfg(target_os = "linux")]
mod host;
#[cfg(target_os = "linux")]
mod node_rate;
#[cfg(any(target_os = "linux", test))]
mod pause;
#[cfg(target_os = "linux")]
mod session;
#[cfg(any(target_os = "linux", test))]
mod sound_path;
#[cfg(test)]
mod test_folder;

#[cfg(target_os = "linux")]
pub use host::{HostError, HostEvent, HostFiles, is_running, run, silence_reason};
