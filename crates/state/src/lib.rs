//! The shared parameter and meter block, and the profile files.

#[cfg(test)]
mod allocation_count;
mod block;
mod engine;
mod live_source;
mod paths;
mod profile;
mod report;
mod settings;
mod state_file;
#[cfg(test)]
mod test_folder;
mod toml_file;

pub use block::{BlockDamage, ReadError};
pub use engine::Engine;
pub use live_source::{HostReport, StateSlot};
pub use paths::{
    MissingVariable, current_profile_file, profiles_folder, settings_file, state_file,
};
pub use profile::Profile;
pub use report::{GpuStatus, HostSnapshot, HostStatus, PassthroughReason};
pub use settings::{MicrophoneId, Settings};
pub use state_file::{StateError, StateReader, StateWriter};
pub use toml_file::TomlFileError;
