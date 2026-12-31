//! Weight loader and CPU inference for the selective remover.

#[cfg(test)]
mod allocation_count;
mod features;
#[cfg(test)]
mod golden;
mod network;
mod remover;
mod weights;

pub use remover::SelectiveRemover;
pub use weights::WeightError;
