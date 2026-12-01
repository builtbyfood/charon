//! Local folders an RDP tab shares as drives (mstsc's "Drives"; the remote sees
//! "<name> on <this computer>"). Off unless a connection lists folders; each is
//! read-write unless marked read-only. The bridge adds the channel
//! (`bridge::rdpdr`); IronRDP's native backend serves the files and keeps every
//! server path inside its folder (no `..`, no links or reparse points out).
//!
//! `check` is pure and tested; `Shares::make` builds the platform backend.

use anyhow::{bail, Result};
use ironrdp_rdpdr::Rdpdr;
use ironrdp_svc::StaticVirtualChannel;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One shared folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveShare {
    /// What the remote calls the drive.
    pub name: String,
    /// The local folder (absolute).
    pub path: String,
    #[serde(default)]
    pub read_only: bool,
}

/// Most folders one connection shares.
pub const MAX_SHARES: usize = 8;

/// A share's problem, or Ok. `exists` = is this path a folder here.
pub fn check(shares: &[DriveShare], exists: impl Fn(&Path) -> bool) -> Result<()> {
    if shares.len() > MAX_SHARES {
        bail!("at most {MAX_SHARES} shared folders");
    }
    let mut seen = std::collections::HashSet::new();
    for s in shares {
        let name = s.name.trim();
        if name.is_empty() || name.chars().count() > 32 {
            bail!("drive name {:?}: 1 to 32 characters", s.name);
        }
        if name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        {
            bail!(
                "drive name {:?} has a character a drive name cannot have",
                s.name
            );
        }
        if !seen.insert(name.to_lowercase()) {
            bail!("two shared folders are both called {name:?}");
        }
        let p = Path::new(&s.path);
        if !p.is_absolute() {
            bail!("{:?} is not a full path", s.path);
        }
        if !exists(p) {
            bail!("{} is not a folder on this computer", s.path);
        }
    }
    Ok(())
}

/// The folders for one connection: builds the RDPDR channel on the bridge's
/// worker thread when the server is ready for it.
pub struct Shares {
    pub shares: Vec<DriveShare>,
    /// "on <computer>" as the remote shows it.
    pub computer: String,
}

impl Shares {
    pub fn new(shares: Vec<DriveShare>) -> Result<Self> {
        check(&shares, |p| p.is_dir())?;
        #[cfg(not(windows))]
        {
            if shares.len() > 1 {
                bail!("on this system one folder can be shared per connection");
            }
            if shares.iter().any(|s| s.read_only) {
                bail!("read-only shared folders need Windows; untick read-only or share nothing");
            }
        }
        Ok(Self {
            shares,
            computer: computer_name(),
        })
    }
}

/// This computer's name (what "Docs on <name>" shows remotely).
pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "charon".into())
}

impl crate::bridge::rdpdr::MakeChannel for Shares {
    fn make(&self) -> Result<StaticVirtualChannel> {
        Ok(StaticVirtualChannel::new(build(
            &self.shares,
            &self.computer,
        )?))
    }

    fn describe(&self) -> String {
        self.shares
            .iter()
            .map(|s| {
                if s.read_only {
                    format!("{} (read-only)", s.name.trim())
                } else {
                    s.name.trim().to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(windows)]
fn build(shares: &[DriveShare], computer: &str) -> Result<Rdpdr> {
    use ironrdp_rdpdr_native::{
        RedirectedDrive, WindowsRdpdrBackendFactory, FIRST_NAMED_DRIVE_DEVICE_ID,
    };
    let mut drives = Vec::new();
    for (i, s) in shares.iter().enumerate() {
        let d = RedirectedDrive::new(
            FIRST_NAMED_DRIVE_DEVICE_ID + i as u32,
            s.name.trim(),
            std::path::PathBuf::from(&s.path),
            s.read_only,
        )
        .map_err(|e| anyhow::anyhow!("{}: {e}", s.path))?;
        drives.push(d);
    }
    let factory = WindowsRdpdrBackendFactory::from_drives(drives)
        .map_err(|e| anyhow::anyhow!("shared folders: {e}"))?;
    let rdpdr = Rdpdr::new(Box::new(factory.build()), computer.to_string())
        .with_drives(Some(factory.initial_drives()));
    Ok(rdpdr)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn build(shares: &[DriveShare], computer: &str) -> Result<Rdpdr> {
    use ironrdp_rdpdr_native::backend::NixRdpdrBackend;
    let Some(s) = shares.first() else {
        bail!("no shared folder");
    };
    let backend = NixRdpdrBackend::new(s.path.clone());
    Ok(Rdpdr::new(Box::new(backend), computer.to_string())
        .with_drives(Some(vec![(1, s.name.trim().to_string())])))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn build(_shares: &[DriveShare], _computer: &str) -> Result<Rdpdr> {
    bail!("shared folders are not supported on this system")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(name: &str, path: &str) -> DriveShare {
        DriveShare {
            name: name.into(),
            path: path.into(),
            read_only: false,
        }
    }

    #[test]
    fn shares_are_checked() {
        let abs = if cfg!(windows) { "C:\\Data" } else { "/data" };
        let yes = |_: &Path| true;
        assert!(check(&[share("Docs", abs)], yes).is_ok());
        assert!(check(&[], yes).is_ok());
        assert!(check(&[share("", abs)], yes).is_err());
        assert!(check(&[share("a:b", abs)], yes).is_err());
        assert!(check(&[share("Docs", abs), share("docs", abs)], yes).is_err());
        assert!(check(&[share("Docs", "relative")], yes).is_err());
        assert!(check(&[share("Docs", abs)], |_| false).is_err());
        let many: Vec<_> = (0..9).map(|i| share(&format!("d{i}"), abs)).collect();
        assert!(check(&many, yes).is_err());
    }

    #[test]
    fn a_real_folder_builds_a_channel() {
        use crate::bridge::rdpdr::MakeChannel;
        let t = tempfile::tempdir().unwrap();
        let s = Shares::new(vec![share("Temp", &t.path().to_string_lossy())]).unwrap();
        assert_eq!(s.describe(), "Temp");
        let ch = s.make().unwrap();
        assert_eq!(ch.channel_name(), Rdpdr::NAME);
    }
}
