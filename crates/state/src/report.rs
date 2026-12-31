use mic_settings_dsp::ChainMeters;

/// What the host tells the window about itself.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HostSnapshot {
    /// All zero in passthrough. The two peaks are the highest of the last 10 frames.
    pub meters: ChainMeters,
    /// Counts on in passthrough too, so it shows that the host is alive.
    pub frames_processed: u64,
    /// The time in the engine for the last whole 10 ms of input, at any block size.
    pub frame_cost_ns_last: u64,
    /// The largest `frame_cost_ns_last` since the engine opened.
    pub frame_cost_ns_max: u64,
    pub host_status: HostStatus,
    /// 0 until the host tells it.
    pub host_sample_rate_hz: u32,
    pub host_block_samples: u32,
    /// The delay of the chain, in passthrough too. It can grow once while the engine runs.
    pub latency_samples: u32,
    pub passthrough_reason: PassthroughReason,
    pub gpu_status: GpuStatus,
}

// The numbers are part of the block, a new meaning gets a new one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum HostStatus {
    #[default]
    NotRunning = 0,
    Running = 1,
    Passthrough = 2,
}

impl HostStatus {
    pub(crate) fn from_number(number: u32) -> Self {
        match number {
            1 => Self::Running,
            2 => Self::Passthrough,
            _ => Self::NotRunning,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum PassthroughReason {
    #[default]
    None = 0,
    StateFileMissing = 1,
    StateFileDamaged = 2,
    WrongFormat = 3,
    PanicCaught = 4,
}

impl PassthroughReason {
    pub(crate) fn from_number(number: u32) -> Self {
        match number {
            1 => Self::StateFileMissing,
            2 => Self::StateFileDamaged,
            3 => Self::WrongFormat,
            4 => Self::PanicCaught,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum GpuStatus {
    #[default]
    Off = 0,
    Starting = 1,
    Active = 2,
    NotAvailable = 3,
    FellBackToCpu = 4,
}

impl GpuStatus {
    pub(crate) fn from_number(number: u32) -> Self {
        match number {
            1 => Self::Starting,
            2 => Self::Active,
            3 => Self::NotAvailable,
            4 => Self::FellBackToCpu,
            _ => Self::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gpu_status_keeps_its_number() {
        let statuses = [
            GpuStatus::Off,
            GpuStatus::Starting,
            GpuStatus::Active,
            GpuStatus::NotAvailable,
            GpuStatus::FellBackToCpu,
        ];
        for (number, status) in (0..).zip(statuses) {
            assert_eq!(status as u32, number);
            assert_eq!(GpuStatus::from_number(number), status);
        }
    }
}
