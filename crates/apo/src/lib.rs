//! Hosts the sound chain inside the Windows audio engine.
#![cfg(windows)]

#[cfg(test)]
mod allocation_count;
mod class;
mod com;
mod setup;
#[cfg(test)]
mod test_folder;

pub use setup::{
    Installation, Installed, Library, Microphone, Reason, Removal, SetupError, Status, Uninstalled,
    install, is_installed_on, recover_audio, repair, status, uninstall,
};
