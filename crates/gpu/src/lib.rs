//! The sound's side of the GPU tier, and what a helper process needs to answer it.

#[cfg(test)]
mod allocation_count;
#[cfg(windows)]
mod ending;
mod error;
mod event;
mod exchange;
mod helper;
mod remover;
#[cfg(windows)]
mod run_value;
#[cfg(test)]
mod test_folder;

#[cfg(windows)]
pub use ending::{HelperEnd, end_helper};
pub use error::GpuError;
pub use event::FRAME_EVENT;
pub use exchange::{Exchange, exchange_file};
pub use helper::{Helper, Request};
pub use remover::{GPU_REMOVER_DELAY_SAMPLES, GpuRemover, RemoverStatus, StatusHandle};
#[cfg(windows)]
pub use run_value::{RUN_VALUE, clear_run_value, set_run_value};
