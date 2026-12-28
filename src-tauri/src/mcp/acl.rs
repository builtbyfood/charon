//! Windows: a file for the current user alone (`super::write_private`).

use anyhow::{ensure, Context, Result};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, EqualSid, GetAce, GetLengthSid, GetSecurityDescriptorControl,
    GetTokenInformation, InitializeAcl, TokenUser, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION,
    DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED,
    TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// FILE_ALL_ACCESS
const FULL: u32 = 0x001F_01FF;

/// Replace the whole access list of `path` by one entry, full control for the current
/// user, and take nothing from the folder. Entries for others go, inherited or not. Then
/// look: a disk without permissions (FAT) may accept this and keep none of it.
pub fn only_me(path: &Path) -> Result<()> {
    let user = current_user()?;
    // SAFETY: `current_user` filled the buffer with a TOKEN_USER, whose SID points into it.
    let me = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();

    // SAFETY: `me` is valid while `user` lives.
    let size = std::mem::size_of::<ACL>()
        + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
        + unsafe { GetLengthSid(me) } as usize;
    let mut list = vec![0u32; size.div_ceil(4)]; // u32s, for its alignment
    let acl = list.as_mut_ptr().cast::<ACL>();
    // SAFETY: `acl` has room for the header and this one entry; `name` ends with a 0.
    let set = unsafe {
        if InitializeAcl(acl, (list.len() * 4) as u32, ACL_REVISION) == 0
            || AddAccessAllowedAce(acl, ACL_REVISION, FULL, me) == 0
        {
            return Err(std::io::Error::last_os_error()).context("make the access list");
        }
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        )
    };
    done(set).context("restrict the file to the current user")?;
    ensure!(
        is_only(&name, me)?,
        "this disk doesn't keep file permissions"
    );
    Ok(())
}

fn done(code: u32) -> std::io::Result<()> {
    match code {
        0 => Ok(()),
        e => Err(std::io::Error::from_raw_os_error(e as i32)),
    }
}

/// The TOKEN_USER of this process, in a buffer aligned for it.
fn current_user() -> Result<Vec<u64>> {
    let mut token = null_mut();
    // SAFETY: the handle is checked and closed; the second call gets the size of `buf`.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error()).context("open the process token");
        }
        let mut size = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let room = (buf.len() * 8) as u32;
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), room, &mut size);
        let failed = std::io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(failed).context("read the current user");
        }
        Ok(buf)
    }
}

/// Is full control for `me` the only entry, with nothing inherited?
fn is_only(name: &[u16], me: PSID) -> Result<bool> {
    let (mut acl, mut sd) = (null_mut::<ACL>(), null_mut());
    // SAFETY: `acl` points into `sd`, which is freed after the last use; an entry is read
    // as an "allow" one only if its type (0) says so.
    unsafe {
        done(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        ))
        .context("read the file's permissions")?;
        let (mut control, mut revision) = (0, 0);
        let mut ace = null_mut();
        let only = GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
            && control & SE_DACL_PROTECTED != 0
            && !acl.is_null()
            && (*acl).AceCount == 1
            && GetAce(acl, 0, &mut ace) != 0
            && {
                let a = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                a.Header.AceType == 0
                    && a.Header.AceFlags == 0
                    && a.Mask == FULL
                    && EqualSid((&raw const a.SidStart).cast_mut().cast(), me) != 0
            };
        LocalFree(sd);
        Ok(only)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::process::Command;

    /// Who may do what with `path`, asked of .NET and not of the code above, by SID: no
    /// names, which depend on the language. (protected, entries, the current user's SID)
    fn listed(path: &Path) -> (bool, Vec<String>, String) {
        let ask = "$ErrorActionPreference = 'Stop'
            $a = [IO.File]::GetAccessControl($env:CHARON_TEST_FILE)
            $a.AreAccessRulesProtected
            [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            $a.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | ForEach-Object {
                '{0} {1} {2} {3}' -f $_.IdentityReference.Value, [int]$_.FileSystemRights, $_.AccessControlType, $_.IsInherited }";
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ask])
            .env("CHARON_TEST_FILE", path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let mut lines = text.lines().map(|l| l.trim().to_string());
        let protected = lines.next().unwrap() == "True";
        let me = lines.next().unwrap();
        (protected, lines.collect(), me)
    }

    /// Exactly one entry: full control for the current user, not inherited.
    pub fn is_private(path: &Path) -> bool {
        let (protected, entries, me) = listed(path);
        protected && entries == [format!("{me} {} Allow False", FULL)]
    }

    pub fn icacls(path: &Path, args: &[&str]) {
        let out = Command::new("icacls")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    /// Everyone may read it, whatever the folder says.
    pub fn open_to_everyone(path: &Path) {
        icacls(path, &["/grant", "*S-1-1-0:R"]);
        let (_, entries, _) = listed(path);
        assert!(
            entries.iter().any(|e| e.starts_with("S-1-1-0 ")),
            "{entries:?}"
        );
    }

    #[test]
    fn a_private_file_is_the_users_alone_whatever_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let write = |p: &Path| crate::mcp::write_private(p, b"made up").unwrap();

        // An older file that everyone may read.
        let old = dir.path().join("old.json");
        std::fs::write(&old, b"x").unwrap();
        open_to_everyone(&old);
        assert!(!is_private(&old));
        write(&old);
        assert!(is_private(&old), "{:?}", listed(&old));

        // A folder that passes nothing on: Windows gives a new file entries of its own.
        let bare = dir.path().join("bare");
        std::fs::create_dir(&bare).unwrap();
        let (_, _, me) = listed(&old);
        icacls(&bare, &["/inheritance:r", "/grant:r", &format!("*{me}:F")]);
        let plain = bare.join("plain.json");
        std::fs::write(&plain, b"x").unwrap();
        assert!(!is_private(&plain), "{:?}", listed(&plain));
        let new = bare.join("new.json");
        write(&new);
        assert!(is_private(&new), "{:?}", listed(&new));

        // A folder that passes on "everyone may read".
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        icacls(&shared, &["/grant", "*S-1-1-0:(OI)(CI)R"]);
        let new = shared.join("new.json");
        write(&new);
        assert!(is_private(&new), "{:?}", listed(&new));
        assert_eq!(std::fs::read(&new).unwrap(), b"made up");
    }

    #[test]
    fn a_file_that_cannot_be_restricted_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(only_me(&dir.path().join("missing.json")).is_err());
    }
}
