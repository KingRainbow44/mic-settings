use std::path::Path;
use std::ptr::null_mut;

use windows::Win32::Foundation::{HANDLE, HLOCAL, LUID};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACL, AdjustTokenPrivileges, CheckTokenMembership, CreateWellKnownSid,
    DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorOwner, IsWellKnownSid, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_DACL_PROTECTED, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, SECURITY_MAX_SID_SIZE,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_PRIVILEGES_ATTRIBUTES,
    WinBuiltinAdministratorsSid,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, Error, HSTRING, Owned, PCWSTR};

use crate::setup::error::{Reason, failed};

/// Who may use a file or folder, in the text form of Windows.
#[derive(Clone, Copy)]
pub(super) enum Access {
    /// Administrators own it, everybody else only reads.
    AdministratorsOnly,
    /// The window may create files here, and the audio engine gets to use them.
    SharedFolder,
    /// The window and the audio engine write into it.
    SharedFile,
}

impl Access {
    // The long ID is the service account 'NT SERVICE\Audiosrv', and IU is whoever is signed in.
    const fn description(self) -> &'static str {
        match self {
            Self::AdministratorsOnly => "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)",
            Self::SharedFolder => {
                "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200ab;;;IU)(A;OIIO;FRFW;;;IU)\
                 (A;;FRFX;;;S-1-5-80-2676549577-1911656217-2625096541-4178041876-1366760775)\
                 (A;OIIO;FRFW;;;S-1-5-80-2676549577-1911656217-2625096541-4178041876-1366760775)\
                 (A;;FRFX;;;BU)"
            }
            Self::SharedFile => {
                "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFW;;;IU)\
                 (A;;FRFW;;;S-1-5-80-2676549577-1911656217-2625096541-4178041876-1366760775)"
            }
        }
    }

    /// Replaces the owner and every right that was there before.
    pub(super) fn apply_to(self, path: &Path) -> Result<(), Reason> {
        let action = || format!("setting the rights of {}", path.display());
        let descriptor = self.parse().map_err(failed(action()))?;
        let (mut owner, mut list) = (PSID::default(), null_mut::<ACL>());
        let (mut is_present, mut is_default) = (BOOL::default(), BOOL::default());
        // SAFETY: the descriptor is valid, and all results outlive the call.
        unsafe {
            GetSecurityDescriptorDacl(
                PSECURITY_DESCRIPTOR(descriptor.0),
                &mut is_present,
                &mut list,
                &mut is_default,
            )
        }
        .map_err(failed(action()))?;
        // SAFETY: the descriptor is valid, and all results outlive the call.
        unsafe {
            GetSecurityDescriptorOwner(
                PSECURITY_DESCRIPTOR(descriptor.0),
                &mut owner,
                &mut is_default,
            )
        }
        .map_err(failed(action()))?;

        // SAFETY: the owner and the list point into the descriptor, which lives until the end.
        unsafe {
            SetNamedSecurityInfoW(
                &HSTRING::from(path),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                Some(owner),
                None,
                Some(list),
                None,
            )
        }
        .ok()
        .map_err(failed(action()))
    }

    fn parse(self) -> Result<Owned<HLOCAL>, Error> {
        let text = HSTRING::from(self.description());
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text and the result outlive the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &text,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }?;

        // SAFETY: the call made the descriptor for us to free, once.
        Ok(unsafe { Owned::new(HLOCAL(descriptor.0)) })
    }
}

/// Do administrators own it, with rights of its own? Only one of them could make it so.
pub(super) fn is_closed(path: &Path) -> Result<bool, Reason> {
    let action = || format!("reading the rights of {}", path.display());
    let (mut owner, mut descriptor) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: the path and both results outlive the call.
    unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(path),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
    }
    .ok()
    .map_err(failed(action()))?;
    // SAFETY: the call made the descriptor for us to free, once.
    let _descriptor = unsafe { Owned::new(HLOCAL(descriptor.0)) };

    let (mut control, mut revision) = (0, 0);
    // SAFETY: the descriptor is valid, and both results outlive the call.
    unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) }
        .map_err(failed(action()))?;
    // SAFETY: the owner points into the descriptor, which lives until the end.
    let is_administrators = unsafe { IsWellKnownSid(owner, WinBuiltinAdministratorsSid) };

    Ok(is_administrators.as_bool() && control & SE_DACL_PROTECTED.0 != 0)
}

type Sid = [u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()];

fn administrators() -> Result<Sid, Error> {
    let mut administrators = Sid::default();
    let group = PSID(administrators.as_mut_ptr().cast());
    let mut group_bytes = SECURITY_MAX_SID_SIZE;
    // SAFETY: the buffer is as long as we say, and aligned for what goes in.
    unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(group),
            &mut group_bytes,
        )
    }?;

    Ok(administrators)
}

/// Does this program run with administrator rights?
pub(super) fn is_elevated() -> Result<bool, Reason> {
    let mut administrators =
        administrators().map_err(failed("reading the rights of this program"))?;
    let group = PSID(administrators.as_mut_ptr().cast());

    // `TokenElevation` also says yes to a token that is no administrator any more.
    let mut is_member = BOOL::default();
    // SAFETY: the group is valid, no token means our own, and the result outlives the call.
    unsafe { CheckTokenMembership(None, group, &mut is_member) }
        .map_err(failed("reading the rights of this program"))?;

    Ok(is_member.as_bool())
}

/// Lets us read what processes of Windows have loaded. An administrator starts without that.
pub(super) fn allow_looking_into_processes() -> Result<(), Error> {
    set_debug_privilege(SE_PRIVILEGE_ENABLED)
}

fn set_debug_privilege(attributes: TOKEN_PRIVILEGES_ATTRIBUTES) -> Result<(), Error> {
    let mut debug = LUID::default();
    // SAFETY: no name means this PC, and the result outlives the call.
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_DEBUG_NAME, &mut debug) }?;

    // SAFETY: takes nothing and gives no handle that has to be closed.
    let process = unsafe { GetCurrentProcess() };
    let mut token = HANDLE::default();
    // SAFETY: the result outlives the call.
    unsafe { OpenProcessToken(process, TOKEN_ADJUST_PRIVILEGES, &mut token) }?;
    // SAFETY: the call succeeded, so the handle is ours to close.
    let token = unsafe { Owned::new(token) };

    let wanted = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: debug, Attributes: attributes }],
    };
    // Windows also says yes when we don't hold it, and then the look itself fails.
    // SAFETY: the token is open for this, and the list has the one entry it names.
    unsafe { AdjustTokenPrivileges(*token, false, Some(&wanted), 0, None, None) }
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::Security::{
        CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, ImpersonateLoggedOnUser, PRIVILEGE_SET,
        PrivilegeCheck, RevertToSelf, SID_AND_ATTRIBUTES, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_IMPERSONATE, TOKEN_QUERY,
    };

    use super::*;

    struct Impersonation;

    impl Drop for Impersonation {
        fn drop(&mut self) {
            // SAFETY: a plain call, it only touches this thread.
            unsafe { RevertToSelf() }.unwrap();
        }
    }

    /// Turns the right to look off, as it is after an ordinary elevation.
    pub(in crate::setup) fn forbid_looking_into_processes() {
        set_debug_privilege(TOKEN_PRIVILEGES_ATTRIBUTES(0)).unwrap();
    }

    pub(in crate::setup) fn may_look_into_processes() -> bool {
        let mut debug = LUID::default();
        // SAFETY: no name means this PC, and the result outlives the call.
        unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_DEBUG_NAME, &mut debug) }.unwrap();
        let mut own = HANDLE::default();
        // SAFETY: the result outlives the call.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own) }.unwrap();
        // SAFETY: the call succeeded, so the handle is ours to close.
        let own = unsafe { Owned::new(own) };

        let mut asked = PRIVILEGE_SET { PrivilegeCount: 1, ..Default::default() };
        asked.Privilege[0].Luid = debug;
        let mut is_enabled = BOOL::default();
        // SAFETY: the token is open for this, and the list has the one entry it names.
        unsafe { PrivilegeCheck(*own, &mut asked, &mut is_enabled) }.unwrap();

        is_enabled.as_bool()
    }

    /// Runs `call` with the rights the owner has outside an elevated terminal.
    pub(in crate::setup) fn as_normal_user(call: impl FnOnce()) {
        let mut own = HANDLE::default();
        let rights = TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_IMPERSONATE | TOKEN_QUERY;
        // SAFETY: the result outlives the call.
        unsafe { OpenProcessToken(GetCurrentProcess(), rights, &mut own) }.unwrap();
        // SAFETY: the call succeeded, so the handle is ours to close.
        let own = unsafe { Owned::new(own) };

        let mut administrators = administrators().unwrap();
        let without = SID_AND_ATTRIBUTES {
            Sid: PSID(administrators.as_mut_ptr().cast()),
            Attributes: 0,
        };
        let mut normal = HANDLE::default();
        // SAFETY: the token is open for this, and the group and the result outlive the call.
        unsafe {
            CreateRestrictedToken(
                *own,
                DISABLE_MAX_PRIVILEGE,
                Some(&[without]),
                None,
                None,
                &mut normal,
            )
        }
        .unwrap();
        // SAFETY: the call succeeded, so the handle is ours to close.
        let normal = unsafe { Owned::new(normal) };

        // SAFETY: the token is open for this.
        unsafe { ImpersonateLoggedOnUser(*normal) }.unwrap();
        let _impersonation = Impersonation;
        call();
    }

    #[test]
    fn windows_understands_every_list_of_rights() {
        for access in [
            Access::AdministratorsOnly,
            Access::SharedFolder,
            Access::SharedFile,
        ] {
            access.parse().unwrap();
        }
    }
}
