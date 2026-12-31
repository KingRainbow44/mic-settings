//! Filters, EQ, compressor, limiter, STFT, meters and the sound chain.

#[cfg(test)]
mod allocation_count;
mod chain;
mod compressor;
mod filter;
mod frame_delay;
mod limiter;
mod meters;
mod params;
mod ramp;
mod remover;
mod stft;

pub use chain::Chain;
pub use meters::ChainMeters;
pub use params::{
    ATTACK_MS_RANGE, ChainParams, CompressorParams, EQ_BANDS, EqBand, FREQUENCY_HZ_RANGE,
    GAIN_DB_RANGE, HIGHPASS_HZ_RANGE, LIMITER_CEILING_DB_RANGE, MAKEUP_DB_RANGE,
    OUTPUT_GAIN_DB_RANGE, ParamError, ParamField, Q_RANGE, RATIO_RANGE, RELEASE_MS_RANGE,
    STRENGTH_RANGE, THRESHOLD_DB_RANGE,
};
pub use ramp::{carried_on, crossfade};
pub use remover::{NullRemover, Remover, RemoverControls};
pub use stft::{Complex, Stft, StftError, sqrt_hann_window};

pub const SAMPLE_RATE_HZ: u32 = 48_000;
/// One frame is 10 ms.
pub const FRAME_SAMPLES: usize = 480;
/// The largest block a host may hand over.
pub const MAX_BLOCK_SAMPLES: usize = 4096;
/// The most the whole chain may add, remover included.
pub const MAX_ADDED_DELAY_SAMPLES: usize = 960;

pub(crate) type Frame = [f32; FRAME_SAMPLES];
