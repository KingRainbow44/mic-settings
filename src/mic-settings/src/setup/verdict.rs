/// How a step of the setup ended, as far as the window has words for it.
#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "only Windows has steps that end")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The end of an install and of a repair.
    Installed(Remarks),
    Uninstalled,
    /// The protection is still lowered, and nobody knows who did it.
    UninstalledButUnprotected,
    NothingWasInstalled,
    PermissionRefused,
    NotStarted(Cause),
    RolledBack(Cause),
    ChangesLeft(Cause),
    NoAudioService,
    /// It died, or it wasn't ours.
    NoAnswer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Remarks {
    pub lowered_protection: bool,
    /// Some services that we stopped didn't start again.
    pub services_are_down: bool,
}

#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "only Windows has steps that end")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    NotLoaded,
    FileMissing,
    Registry,
    Unplugged,
    NoBackup,
    AlreadyRunning,
    NothingToRepair,
    NoSound,
    WrongFormat,
    TakesNoEffects,
    ServiceStuck,
    SavedSettings,
    HelperOfAnotherCopy,
    Other,
    /// We couldn't see whether Windows loaded the effect.
    CannotTell,
}

#[cfg(any(windows, test))]
impl Verdict {
    /// Tells our answer from the code of a crash. The rest of it is a kind and a detail.
    const OURS: u32 = 0x4D53_0000;

    /// The exit code of a step that the window started.
    pub fn code(self) -> i32 {
        let (kind, detail) = match self {
            Self::Installed(remarks) => (0, remarks.bits()),
            Self::Uninstalled => (1, 0),
            Self::UninstalledButUnprotected => (2, 0),
            Self::NothingWasInstalled => (3, 0),
            Self::PermissionRefused => (4, 0),
            Self::NotStarted(cause) => (5, cause as u32),
            Self::RolledBack(cause) => (6, cause as u32),
            Self::ChangesLeft(cause) => (7, cause as u32),
            Self::NoAudioService => (8, 0),
            Self::NoAnswer => (9, 0),
        };

        (Self::OURS | kind << 8 | detail).cast_signed()
    }

    pub fn from_code(code: u32) -> Self {
        if code & 0xFFFF_0000 != Self::OURS {
            return Self::NoAnswer;
        }

        let [detail, kind, ..] = code.to_le_bytes();
        let cause = CAUSES.get(usize::from(detail)).copied();
        let cause = cause.unwrap_or(Cause::Other);
        match kind {
            0 => Self::Installed(Remarks::from_bits(detail)),
            1 => Self::Uninstalled,
            2 => Self::UninstalledButUnprotected,
            3 => Self::NothingWasInstalled,
            4 => Self::PermissionRefused,
            5 => Self::NotStarted(cause),
            6 => Self::RolledBack(cause),
            7 => Self::ChangesLeft(cause),
            8 => Self::NoAudioService,
            _ => Self::NoAnswer,
        }
    }
}

#[cfg(any(windows, test))]
impl Remarks {
    fn bits(self) -> u32 {
        u32::from(self.lowered_protection) | u32::from(self.services_are_down) << 1
    }

    fn from_bits(bits: u8) -> Self {
        Self {
            lowered_protection: bits & 1 != 0,
            services_are_down: bits & 2 != 0,
        }
    }
}

/// In the order of the enum, because the exit code carries the position.
#[cfg(any(windows, test))]
const CAUSES: [Cause; 15] = [
    Cause::NotLoaded,
    Cause::FileMissing,
    Cause::Registry,
    Cause::Unplugged,
    Cause::NoBackup,
    Cause::AlreadyRunning,
    Cause::NothingToRepair,
    Cause::NoSound,
    Cause::WrongFormat,
    Cause::TakesNoEffects,
    Cause::ServiceStuck,
    Cause::SavedSettings,
    Cause::HelperOfAnotherCopy,
    Cause::Other,
    Cause::CannotTell,
];

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Every verdict there is.
    pub fn all() -> Vec<Verdict> {
        let mut all = vec![
            Verdict::Uninstalled,
            Verdict::UninstalledButUnprotected,
            Verdict::NothingWasInstalled,
            Verdict::PermissionRefused,
            Verdict::NoAudioService,
            Verdict::NoAnswer,
        ];
        for bits in 0..4 {
            all.push(Verdict::Installed(Remarks::from_bits(bits)));
        }
        for cause in CAUSES {
            all.push(Verdict::NotStarted(cause));
            all.push(Verdict::RolledBack(cause));
            all.push(Verdict::ChangesLeft(cause));
        }

        all
    }

    #[test]
    fn every_verdict_survives_its_way_through_the_exit_code() {
        assert_eq!(CAUSES.last(), Some(&Cause::CannotTell));
        for verdict in all() {
            let code = verdict.code();
            assert_eq!(Verdict::from_code(code.cast_unsigned()), verdict);
        }
    }

    #[test]
    fn a_crash_and_the_codes_for_scripts_are_no_answer() {
        const ACCESS_VIOLATION: u32 = 0xC000_0005;
        const STILL_ACTIVE: u32 = 259;

        for code in [0, 1, 2, 3, 5, 7, 101, STILL_ACTIVE, ACCESS_VIOLATION] {
            assert_eq!(Verdict::from_code(code), Verdict::NoAnswer, "{code}");
        }
    }
}
