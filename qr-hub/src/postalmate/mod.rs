//! PostalMate (`PM_Win.exe`) integration: direct tracking/RMA injection, automatic UPS
//! carrier override & warning confirmation for non-1Z QR scans, seamless QR interception
//! on the Drop-Off scan box, keyboard shortcuts, `F4` carrier dropdown opener, verified
//! `Receipt Options` (`TFormPMReceiptPrintConfirm`) auto-skip, `F3` Postal Pro summon,
//! green in-PostalMate update banner, Windows system tray icon, and native Win32
//! `WS_EX_NOACTIVATE` overlays.

#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod hud;
#[cfg(windows)]
mod pmtools;
#[cfg(windows)]
mod pmtools_btn;
#[cfg(windows)]
mod qr_alias_btn;
#[cfg(windows)]
mod settings_btn;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod update_banner;
#[cfg(windows)]
mod worker;

use std::sync::Arc;

use crate::config::PostalMateConfig;
use crate::domain::parser::{classify_scan, ScanRoute};

/// Visual state for the green in-PostalMate "Update Available" banner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateBannerVisual {
    #[default]
    Hidden,
    Available {
        version: String,
    },
    Downloading {
        version: String,
        pct: Option<u8>,
    },
    Verifying {
        version: String,
    },
    Restarting {
        version: String,
    },
    Failed {
        version: String,
    },
}

impl UpdateBannerVisual {
    pub fn is_visible(&self) -> bool {
        !matches!(self, Self::Hidden)
    }

    pub fn is_clickable(&self) -> bool {
        matches!(self, Self::Available { .. } | Self::Failed { .. })
    }

    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Hidden => None,
            Self::Available { version }
            | Self::Downloading { version, .. }
            | Self::Verifying { version }
            | Self::Restarting { version }
            | Self::Failed { version } => Some(version),
        }
    }
}

/// Snapshot of PostalMate & PMTools connection and active screen state for the Postal Pro UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostalMateStatus {
    pub postalmate_running: bool,
    pub dropoff_open: bool,
    pub pmtools_running: bool,
    pub pmtools_checkout_open: bool,
    pub last_message: Option<String>,
}

/// Commands sent from the Postal Pro UI thread to the PostalMate Win32 worker thread.
#[derive(Debug, Clone)]
pub enum PostalMateCommand {
    UpdateConfig(PostalMateConfig),
    RegisterMainWindow(isize),
    InjectTracking {
        text: String,
        set_carrier_ups: bool,
        stay_in_qr_hub: bool,
    },
    DismissQrHubToDropOff,
    HideMainWindow,
    ShowMainWindow,
    NotifyUpdateAvailable {
        version: String,
    },
    NotifyUpdated {
        version: String,
    },
    SetUpdateBanner(UpdateBannerVisual),
    Shutdown,
}

/// Events emitted by the PostalMate Win32 worker thread back to the Postal Pro UI.
#[derive(Debug, Clone)]
pub enum PostalMateEvent {
    /// Associate pressed `F3` in PostalMate or clicked **QR Hub [F3]** on the docked HUD.
    SummonQrHub,
    /// Ephemeral QR Hub window was auto-dismissed on focus loss or F3.
    HideWindow,
    /// User chose **Settings** from the system tray menu.
    OpenSettings,
    /// User clicked the **Postal Pro Settings** button on PostalMate's Other Activities tab.
    OpenPostalMateSettings,
    /// User chose **Check for Updates** from the system tray menu.
    CheckForUpdates,
    /// Periodic quiet background update check triggered from the always-running Win32 timer.
    BackgroundUpdateCheck,
    /// User clicked the green **Update Available** banner inside PostalMate.
    InstallUpdateFromBanner,
    /// User chose **Exit Postal Pro** from the system tray menu.
    ExitRequested,
    /// An unambiguous return QR (`AFNLFBF|`, `AFNLF|`, `HR|`, `UNPK-`) was scanned
    /// directly inside PostalMate's Drop-Off tracking box and intercepted cleanly.
    InterceptedQrScan { raw_payload: String },
    /// Result of injecting an extracted RMA / tracking string into PostalMate's Drop-Off screen.
    InjectionResult {
        text: String,
        injected: bool,
        message: String,
    },
    /// Connection / Drop-Off status changed.
    Status(PostalMateStatus),
    /// User toggled an option or dragged an overlay inside PostalMate; persist to `config.json`.
    ConfigUpdated(PostalMateConfig),
}

/// Returns `true` as soon as the first few keystrokes typed into PostalMate's Drop-Off
/// tracking box unambiguously identify a return QR code (`AFNLF`, `UNPK-`, or `HR|`,
/// case-insensitive for Caps Lock inversion).
///
/// Triggering early (at 3–5 chars) lets the hook swallow the rest of the QR stream before
/// PostalMate's 70-character `TEdit` limit truncates it or raises "Tracking number too long".
pub fn is_streaming_qr_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    if bytes.len() >= 5
        && (prefix[..5].eq_ignore_ascii_case("AFNLF") || prefix[..5].eq_ignore_ascii_case("UNPK-"))
    {
        return true;
    }
    bytes.len() >= 3 && prefix[..3].eq_ignore_ascii_case("HR|")
}

/// Returns `true` when `raw_text` scanned inside PostalMate's Drop-Off tracking box is an
/// unambiguous return QR code that QR Hub should intercept, print, and replace with the
/// extracted RMA/content.
///
/// Regular pre-labeled carrier barcodes — including `1Z...` UPS labels — return `false` so
/// they flow straight into PostalMate without printing a duplicate 4" x 6" QR label.
/// (`1Z...` phone QR codes are scanned by pressing `F3` to bring up QR Hub.)
pub fn should_auto_intercept_in_postalmate(raw_text: &str) -> bool {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    matches!(
        classify_scan(trimmed),
        ScanRoute::NoBoxNoLabel { .. }
            | ScanRoute::CustomerPacked { .. }
            | ScanRoute::HappyReturn { .. }
            | ScanRoute::Unpacked { .. }
    )
}

/// Returns `true` when an injected QR Hub tracking/RMA code should be explicitly switched
/// from PostalMate's default `Auto-Detect` carrier to `UPS`.
///
/// Standard `1Z...` UPS tracking numbers are already auto-detected by PostalMate, so they
/// return `false`; all other QR Hub payloads (Amazon RMAs, Happy Returns, non-1Z UNPK)
/// return `true`.
pub fn should_set_ups_carrier(tracking: &str) -> bool {
    let trimmed = tracking.trim();
    !trimmed.is_empty() && !trimmed.to_ascii_uppercase().starts_with("1Z")
}

#[cfg(windows)]
pub struct PostalMateHandle {
    tx: std::sync::mpsc::Sender<PostalMateCommand>,
    rx: std::sync::mpsc::Receiver<PostalMateEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl PostalMateHandle {
    pub fn spawn(
        initial_config: PostalMateConfig,
        wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("postalmate-bridge".to_string())
            .spawn(move || worker::run(initial_config, cmd_rx, evt_tx, wake_ui))
            .ok();
        Self {
            tx: cmd_tx,
            rx: evt_rx,
            thread,
        }
    }

    pub fn send(&self, cmd: PostalMateCommand) {
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<PostalMateEvent> {
        self.rx.try_recv().ok()
    }
}

#[cfg(windows)]
impl Drop for PostalMateHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(PostalMateCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(windows))]
pub struct PostalMateHandle;

#[cfg(not(windows))]
impl PostalMateHandle {
    pub fn spawn(
        _initial_config: PostalMateConfig,
        _wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self
    }

    pub fn send(&self, _cmd: PostalMateCommand) {}

    pub fn try_recv(&self) -> Option<PostalMateEvent> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_intercept_matches_only_unambiguous_return_qrs() {
        // Unambiguous return QRs -> intercept seamlessly inside PostalMate
        assert!(should_auto_intercept_in_postalmate("AFNLFBF|RMA123|EXTRA"));
        assert!(should_auto_intercept_in_postalmate("afnlfbf|rMa123|extra"));
        assert!(should_auto_intercept_in_postalmate("AFNLF|RMA999|EXTRA"));
        assert!(should_auto_intercept_in_postalmate("HR|ABC123"));
        assert!(should_auto_intercept_in_postalmate("hr|aBc123"));
        assert!(should_auto_intercept_in_postalmate("UNPK-1Z123456_1031"));
        assert!(should_auto_intercept_in_postalmate("unpk-abc_1031"));

        // Pre-labeled carrier barcodes (including 1Z UPS) -> pass through untouched!
        assert!(!should_auto_intercept_in_postalmate("1Z12E33Y3451233145"));
        assert!(!should_auto_intercept_in_postalmate("1z12e33y3451233145"));
        assert!(!should_auto_intercept_in_postalmate("789012345678"));
        assert!(!should_auto_intercept_in_postalmate(
            "9400111899223344556677"
        ));
        assert!(!should_auto_intercept_in_postalmate("   "));
    }

    #[test]
    fn streaming_prefix_triggers_early_only_for_unambiguous_qrs() {
        assert!(!is_streaming_qr_prefix("AFNL"));
        assert!(is_streaming_qr_prefix("AFNLF"));
        assert!(is_streaming_qr_prefix("afnlf"));
        assert!(is_streaming_qr_prefix("AFNLFBF|RMA"));
        assert!(is_streaming_qr_prefix("UNPK-"));
        assert!(is_streaming_qr_prefix("unpk-"));
        assert!(!is_streaming_qr_prefix("HR"));
        assert!(is_streaming_qr_prefix("HR|"));
        assert!(is_streaming_qr_prefix("hr|"));

        // Never trigger on regular carrier barcodes
        assert!(!is_streaming_qr_prefix("1Z12E33Y"));
        assert!(!is_streaming_qr_prefix("789012345"));
        assert!(!is_streaming_qr_prefix("940011189"));
    }

    #[test]
    fn ups_carrier_override_skips_1z_and_applies_to_all_other_qr_codes() {
        assert!(!should_set_ups_carrier("1Z12E33Y3451233145"));
        assert!(!should_set_ups_carrier("1z12e33y3451233145"));
        assert!(!should_set_ups_carrier("   "));
        assert!(should_set_ups_carrier("DZWKHBHRRRMA"));
        assert!(should_set_ups_carrier("HR|ABC123456"));
        assert!(should_set_ups_carrier("RMA-998877"));
    }
}
