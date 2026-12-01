//! Where Charon keeps its data. Portable mode wins if `portable.flag` sits beside the exe.

use anyhow::{Context, Result};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub portable: bool,
    pub data_dir: PathBuf,
}

impl AppPaths {
    pub fn detect() -> Result<Self> {
        let exe = std::env::current_exe().context("current_exe")?;
        let exe_dir = exe.parent().context("exe has no parent dir")?.to_path_buf();

        let (portable, data_dir) = if exe_dir.join("portable.flag").exists() {
            (true, exe_dir.join("data"))
        } else {
            let base = dirs::config_dir().context("no config dir on this platform")?;
            (false, base.join("charon"))
        };

        std::fs::create_dir_all(&data_dir).context("create data dir")?;
        std::fs::create_dir_all(data_dir.join("profiles"))?;
        Ok(Self { portable, data_dir })
    }

    /// Where the embedded browser keeps its profile (cache, storage), when it
    /// should not be the platform default: beside the data in portable mode (so a
    /// portable Charon leaves nothing in %LOCALAPPDATA%), and a separate
    /// `webview-dev` for debug builds so a dev loop never shares a profile with
    /// an installed or portable exe. `None` = leave it to Tauri.
    pub fn webview_data_dir(&self) -> Option<PathBuf> {
        if self.portable {
            Some(self.data_dir.join("webview"))
        } else if cfg!(debug_assertions) {
            Some(self.data_dir.join("webview-dev"))
        } else {
            None
        }
    }
}

/// WebView2 (Windows) browser arguments for every Charon window: wry's defaults
/// plus no background throttling. A covered or unfocused window is otherwise
/// "hidden" to Chromium (native occlusion), its timers are throttled, and an RDP
/// tab's client stops drawing frames until the next input (stale screenshots for
/// MCP agents, a picture that lags the remote desktop). Every webview sharing a
/// profile must be created with the same arguments, so main and tab windows both
/// use this. Tauri's `background_throttling` does nothing on Windows.
pub const WEBVIEW2_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,IntensiveWakeUpThrottling --disable-background-timer-throttling --disable-renderer-backgrounding --disable-backgrounding-occluded-windows";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webview_args_keep_wrys_defaults_and_stop_throttling() {
        // One --disable-features: a second one would replace the first.
        assert_eq!(WEBVIEW2_ARGS.matches("--disable-features=").count(), 1);
        for f in [
            "msWebOOUI",
            "msPdfOOUI",
            "msSmartScreenProtection",
            "CalculateNativeWinOcclusion",
        ] {
            assert!(WEBVIEW2_ARGS.contains(f), "{f}");
        }
        assert!(WEBVIEW2_ARGS.contains("--disable-background-timer-throttling"));
        assert!(!WEBVIEW2_ARGS.contains("  "), "{WEBVIEW2_ARGS:?}");
    }

    #[test]
    fn portable_keeps_the_webview_profile_beside_the_data() {
        let p = AppPaths {
            portable: true,
            data_dir: PathBuf::from("X:/charon/data"),
        };
        assert_eq!(
            p.webview_data_dir(),
            Some(PathBuf::from("X:/charon/data").join("webview"))
        );
        let installed = AppPaths {
            portable: false,
            data_dir: PathBuf::from("X:/cfg/charon"),
        };
        assert_eq!(
            installed.webview_data_dir().is_some(),
            cfg!(debug_assertions)
        );
    }
}
