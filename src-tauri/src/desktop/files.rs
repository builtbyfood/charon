//! Files copied through an RDP tab's clipboard (MS-RDPECLIP file lists, carried
//! by the web client): where a remote file lands on this machine, and the local
//! files a user sends. Names and relative paths in a remote file list come from
//! the server, so they are untrusted: `safe_target` keeps every one inside the
//! folder the user picked (no `..`, no absolute or drive paths, no stream names,
//! no Windows device names). Pure + tested except the fs walker.

use anyhow::{bail, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Names Windows reserves for devices (with or without an extension).
const DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// One path component from a remote file list, or why it is refused.
pub fn check_component(c: &str) -> Result<()> {
    if c.is_empty() || c == "." || c == ".." {
        bail!("bad name {c:?}");
    }
    if c.chars().any(|ch| {
        ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        bail!("name {c:?} has a character a file name cannot have");
    }
    if c.ends_with('.') || c.ends_with(' ') {
        bail!("name {c:?} ends with a dot or space");
    }
    let stem = c.split('.').next().unwrap_or(c).trim_end();
    if DEVICES.iter().any(|d| d.eq_ignore_ascii_case(stem)) {
        bail!("{c:?} is a device name");
    }
    if c.len() > 255 {
        bail!("name too long");
    }
    Ok(())
}

/// Where a remote file (`rel` = its folder in the copied collection, `\`- or
/// `/`-separated, may be empty; `name` = its name) lands under `dir`.
pub fn safe_target(dir: &Path, rel: &str, name: &str) -> Result<PathBuf> {
    let mut out = dir.to_path_buf();
    for c in rel.split(['\\', '/']).filter(|c| !c.is_empty()) {
        check_component(c)?;
        out.push(c);
    }
    check_component(name)?;
    out.push(name);
    Ok(out)
}

/// `p`, or `name (2).ext`, `name (3).ext`… — the first that `exists` says is free.
pub fn unique_path(p: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if !exists(p) {
        return p.to_path_buf();
    }
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut n = 2u32;
    loop {
        let cand = p.with_file_name(format!("{stem} ({n}){ext}"));
        if !exists(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// A local file or folder the user sends, as the web client's file list wants it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LocalEntry {
    /// Absolute local path (files only are read).
    pub local: String,
    pub name: String,
    /// Folder within the sent collection, `\`-separated; None at the root.
    pub path: Option<String>,
    pub size: u64,
    /// ms since the Unix epoch.
    pub last_modified: u64,
    pub is_dir: bool,
}

/// Most entries one send may hold, and most bytes (the web client keeps each
/// file in memory while the remote pastes it).
pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The files and folders under `paths` (each a root of the collection), folders
/// walked depth first; symlinks are not followed.
pub fn list_local(paths: &[String]) -> Result<Vec<LocalEntry>> {
    let mut out = Vec::new();
    let mut total = 0u64;
    for p in paths {
        walk(Path::new(p), None, &mut out, &mut total)?;
    }
    Ok(out)
}

fn walk(p: &Path, rel: Option<&str>, out: &mut Vec<LocalEntry>, total: &mut u64) -> Result<()> {
    let md = std::fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() {
        return Ok(());
    }
    if out.len() >= MAX_ENTRIES {
        bail!("more than {MAX_ENTRIES} files and folders; send fewer at a time");
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned());
    let last_modified = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    out.push(LocalEntry {
        local: p.to_string_lossy().into_owned(),
        name: name.clone(),
        path: rel.map(str::to_string),
        size: if md.is_dir() { 0 } else { md.len() },
        last_modified,
        is_dir: md.is_dir(),
    });
    if md.is_dir() {
        let child_rel = match rel {
            Some(r) => format!("{r}\\{name}"),
            None => name,
        };
        let mut kids: Vec<_> = std::fs::read_dir(p)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        kids.sort();
        for k in kids {
            walk(&k, Some(&child_rel), out, total)?;
        }
    } else {
        *total += md.len();
        if *total > MAX_BYTES {
            bail!("more than 2 GB at once; send fewer files, or use a mounted drive");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names_stay_inside_the_folder() {
        let d = Path::new("C:/in");
        assert_eq!(safe_target(d, "", "a.txt").unwrap(), d.join("a.txt"));
        assert_eq!(
            safe_target(d, "docs\\img", "p.png").unwrap(),
            d.join("docs").join("img").join("p.png")
        );
        for (rel, name) in [
            ("..", "a"),
            ("docs\\..\\..", "a"),
            ("", ".."),
            ("C:", "a"),
            ("", "C:\\x"),
            ("", "a/b"),
            ("", "a.txt:stream"),
            ("", "con"),
            ("x", "NUL.txt"),
            ("", "trail."),
            ("", "trail "),
            ("", "bell\u{7}"),
            ("", ""),
        ] {
            assert!(safe_target(d, rel, name).is_err(), "{rel:?} {name:?}");
        }
        // Empty components (leading / doubled separators) are skipped, not roots.
        assert_eq!(
            safe_target(d, "\\docs\\\\", "a").unwrap(),
            d.join("docs").join("a")
        );
        assert!(check_component("console.log").is_ok());
    }

    #[test]
    fn taken_names_get_a_number() {
        let p = Path::new("/x/report.pdf");
        assert_eq!(unique_path(p, |_| false), p);
        let taken = [
            PathBuf::from("/x/report.pdf"),
            PathBuf::from("/x/report (2).pdf"),
        ];
        assert_eq!(
            unique_path(p, |c| taken.iter().any(|t| t == c)),
            PathBuf::from("/x/report (3).pdf")
        );
        assert_eq!(
            unique_path(Path::new("/x/Makefile"), |c| c == Path::new("/x/Makefile")),
            PathBuf::from("/x/Makefile (2)")
        );
    }

    #[test]
    fn local_folders_list_with_relative_paths() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("pack");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        std::fs::write(root.join("sub").join("b.bin"), b"xy").unwrap();
        let l = list_local(&[root.to_string_lossy().into_owned()]).unwrap();
        let v: Vec<_> = l
            .iter()
            .map(|e| (e.name.as_str(), e.path.as_deref(), e.is_dir, e.size))
            .collect();
        assert_eq!(
            v,
            vec![
                ("pack", None, true, 0),
                ("a.txt", Some("pack"), false, 5),
                ("sub", Some("pack"), true, 0),
                ("b.bin", Some("pack\\sub"), false, 2),
            ]
        );
    }
}
