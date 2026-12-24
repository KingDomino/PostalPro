//! Homepage: invisible root-level scan capture, prompts, notices, QR materialization,
//! raw-data box, reprint, counter instructions, banners/toasts and the version footer.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, text::LayoutJob, Align, Align2, Color32, CursorIcon, Event, Frame, Id, Key, Label,
    Layout, Margin, Mesh, Modal, Modifiers, ScrollArea, Sense, Shadow, Shape, Stroke, StrokeKind,
    TextEdit, Ui, Vec2,
};

use postal_annex_qr_scanner::clipboard;
use postal_annex_qr_scanner::config::{AppConfig, LoadedConfig};
use postal_annex_qr_scanner::domain::{
    AlertBadge, AppEffect, PrintJob, PrintTrigger, PromptKind, ScanBuffer, ScannerStateMachine,
    ScreenState,
};
use postal_annex_qr_scanner::installer;
use postal_annex_qr_scanner::postalmate::{
    should_set_ups_carrier, PostalMateCommand, PostalMateEvent, PostalMateHandle, PostalMateStatus,
    UpdateBannerVisual,
};
use postal_annex_qr_scanner::printer::{PrintEvent, PrintWorker};
use postal_annex_qr_scanner::qr::{
    self,
    animation::{self, QrAnimation},
    QrMatrix, QUIET_ZONE_MODULES,
};
use postal_annex_qr_scanner::updater::{
    self, AvailableUpdate, UpdateEvent, UpdateWorker, VersionChangelog, CURRENT_VERSION,
};

use super::colors::*;
use super::{
    blink_phase, boxed, card_width, chrome, close_icon_button, download_progress_bar, flat_button,
    font_bold, font_bold_italic, font_mono, font_regular, font_semibold, install_theme, label,
    modal_frame, overlay_button, paint_dashed_rule, paint_gear, secondary_button_style, settings,
    snap_to_pixel, text_button_width, text_format, whats_new, ButtonStyle, FontSupport,
    CONFIG_SAVE_DEBOUNCE, COPIED_FEEDBACK, MODAL_WIDTH, QR_PREVIEW_SIZE,
};

const HAPPY_RETURN_QUESTION: &str =
    "This appears to be a Happy Return, have you already tried accepting through PostalMate?";
const CUSTOMER_PACKED_QUESTION: &str =
    "This item is marked as customer packed. Has it been properly packed yet?";
const HAPPY_RETURN_NOTE: &str = "Please try this return in PostalMate first.";
const PACKING_NOTICE: &str = "Please charge customer for appropriate packing materials.";
const UNRECOGNIZED_WARNING: &str =
    "Please check the return location of this QR code before accepting it.";
const COUNTER_INSTRUCTIONS: [&str; 3] = [
    "1. Scan QR in PostalMate Drop-Off, or press F3 to open Postal Pro",
    "2. Label prints automatically to configured printer \u{2014} place on item",
    "3. Extracted RMA / tracking injects straight into PostalMate (Ctrl+V backup)",
];

/// Encoded QR matrix plus its materialization animation clock.
pub(super) struct CachedQr {
    pub matrix: QrMatrix,
    pub anim: QrAnimation,
}

/// Who queued a print job (events come back from the worker in FIFO order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrintOrigin {
    Scan,
    Test,
}

/// Inline feedback for the Settings "Test Print" button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TestPrintStatus {
    Idle,
    Sending,
    Sent,
    Failed(String),
}

/// UI-side view of the auto-updater lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying,
    ReadyToRestart,
    /// The last update check failed.
    Error(String),
    /// The last install attempt failed (offers Retry).
    InstallFailed(String),
}

/// A dismissible, non-blocking red toast.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ErrorToast {
    title: &'static str,
    message: String,
}

/// Deferred banner / toast actions (applied after drawing to keep borrows simple).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BannerAction {
    InstallUpdate,
    DismissUpdate,
    AddDesktopShortcut,
    DismissInstalled,
    OpenSettings,
    DismissPrintError,
    DismissMiscError,
}

/// Deferred card actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardAction {
    OpenSettings,
    Confirm(bool),
    Override,
    CopyAll,
    Reprint,
    Reset,
}

/// Which decoupled UI surface (if any) the Postal Pro window is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowView {
    /// Quietly running in the system tray — no window visible on screen.
    Hidden,
    /// Standalone Postal Pro Settings window (opened from Other Activities or system tray).
    Settings,
    /// Drop-Off QR Hub scanner window (summoned ONLY from PostalMate's Drop-Off screen).
    QrHub,
}

/// The Postal Pro companion & QR Hub application.
pub struct ScannerApp {
    pub(super) config: AppConfig,
    window_view: WindowView,
    state: ScannerStateMachine,
    scan_buffer: ScanBuffer,
    pub(super) print_worker: PrintWorker,
    pub(super) update_worker: UpdateWorker,
    pub(super) postalmate: PostalMateHandle,
    pub(super) postalmate_status: PostalMateStatus,
    last_pm_injection: Option<(String, bool)>,
    summoned_from_postalmate: bool,
    from_postalmate_stream_intercept: bool,
    return_to_tray_after_settings: bool,
    hide_to_tray_pending: bool,
    allow_exit: bool,

    cached_qr: Option<CachedQr>,
    qr_error: Option<String>,
    /// The last clipboard write failed, so the scan's "Copied" badge would be wrong.
    clipboard_failed: bool,
    /// Whether Settings shows the update-channel picker; decided on the first Settings
    /// frame (Shift held while opening) so store staff don't switch channels by accident.
    pub(super) show_channel_picker: Option<bool>,
    copied_until: Option<Instant>,
    screen_changed_at: Instant,
    pending_prints: VecDeque<PrintOrigin>,

    pub(super) settings_open: bool,
    pub(super) settings_tab: settings::SettingsTab,
    pub(super) whats_new_open: bool,
    manual_input_open: bool,
    manual_input_text: String,
    manual_input_just_opened: bool,
    pub(super) whats_new_entries: Vec<VersionChangelog>,
    unread_since_version: Option<String>,
    pub(super) printers: Vec<String>,
    pub(super) printers_refreshing: bool,
    pub(super) printers_error: Option<String>,
    pub(super) test_print: TestPrintStatus,
    pub(super) config_dirty_at: Option<Instant>,
    pub(super) config_error: Option<String>,

    pub(super) update_phase: UpdatePhase,
    pub(super) available_update: Option<AvailableUpdate>,
    pub(super) installing_update: bool,
    update_banner_dismissed: bool,
    installed_banner_visible: bool,
    pub(super) shortcut_feedback: Option<(bool, String)>,

    print_error: Option<String>,
    misc_error: Option<ErrorToast>,
    fonts: FontSupport,
    brand_logo: Option<egui::TextureHandle>,
    scan_started_at: Option<Instant>,
}

impl ScannerApp {
    /// Builds the app: theme + fonts, config, background print/update workers.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        just_installed: bool,
        just_updated: bool,
        start_hidden_in_tray: bool,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        let fonts = install_theme(&ctx);
        let brand_logo = load_brand_logo(&ctx);
        let LoadedConfig {
            mut config,
            existed: had_existing_config,
            warning: config_warning,
        } = AppConfig::load_with_existing_flag();

        let auto_open_whats_new = should_auto_open_whats_new(
            just_updated,
            had_existing_config,
            config.last_seen_version.as_deref(),
            CURRENT_VERSION,
        );
        // On a fresh install, record the initial version right away so normal restarts stay quiet.
        // After an update, keep `last_seen_version` at the previous version until the user closes
        // "What's New?" so any skipped intermediate changelogs remain queued if they update again.
        if !auto_open_whats_new && config.last_seen_version.as_deref() != Some(CURRENT_VERSION) {
            config.last_seen_version = Some(CURRENT_VERSION.to_string());
            let _ = config.save();
        }
        // Read after the fresh-install write above, so a manual "What's New?" on a fresh
        // install shows only this version instead of every embedded changelog.
        let unread_since_version = config.last_seen_version.clone();

        let whats_new_entries =
            updater::initial_unread_changelogs(unread_since_version.as_deref(), CURRENT_VERSION);

        let repaint_ctx = ctx.clone();
        let repaint_cb: Arc<dyn Fn() + Send + Sync> =
            Arc::new(move || repaint_ctx.request_repaint());
        let print_worker = PrintWorker::spawn(Some(Arc::clone(&repaint_cb)));
        let update_worker = UpdateWorker::spawn(Some(Arc::clone(&repaint_cb)));
        let postalmate = PostalMateHandle::spawn(config.postalmate.clone(), Some(repaint_cb));
        if just_updated {
            postalmate.send(PostalMateCommand::NotifyUpdated {
                version: CURRENT_VERSION.to_string(),
            });
        }

        print_worker.refresh_printers();
        // Queue the changelog first: the worker is serial and the check waits 1 s.
        if auto_open_whats_new {
            update_worker.fetch_changelog(
                config.github_repo.clone(),
                unread_since_version.clone(),
                CURRENT_VERSION.to_string(),
            );
        }
        if config.auto_check_updates {
            update_worker.check(
                config.github_repo.clone(),
                config.update_channel,
                true,
                Some(Duration::from_secs(1)),
            );
        }

        Self {
            config,
            window_view: if start_hidden_in_tray {
                WindowView::Hidden
            } else {
                WindowView::Settings
            },
            state: ScannerStateMachine::new(),
            scan_buffer: ScanBuffer::new(),
            print_worker,
            update_worker,
            postalmate,
            postalmate_status: PostalMateStatus::default(),
            last_pm_injection: None,
            summoned_from_postalmate: false,
            from_postalmate_stream_intercept: false,
            return_to_tray_after_settings: false,
            hide_to_tray_pending: false,
            allow_exit: false,
            cached_qr: None,
            qr_error: None,
            clipboard_failed: false,
            show_channel_picker: None,
            copied_until: None,
            screen_changed_at: Instant::now(),
            pending_prints: VecDeque::new(),
            settings_open: false,
            settings_tab: settings::SettingsTab::PostalMate,
            whats_new_open: auto_open_whats_new,
            manual_input_open: false,
            manual_input_text: String::new(),
            manual_input_just_opened: false,
            whats_new_entries,
            unread_since_version,
            printers: Vec::new(),
            printers_refreshing: true,
            printers_error: None,
            test_print: TestPrintStatus::Idle,
            config_dirty_at: None,
            config_error: None,
            update_phase: UpdatePhase::Idle,
            available_update: None,
            installing_update: false,
            update_banner_dismissed: false,
            installed_banner_visible: just_installed,
            shortcut_feedback: None,
            print_error: None,
            misc_error: config_warning.map(|message| ErrorToast {
                title: "Settings reset",
                message,
            }),
            fonts,
            brand_logo,
            scan_started_at: None,
        }
    }

    // -----------------------------------------------------------------------
    // Actions shared with modal overlays
    // -----------------------------------------------------------------------

    pub(super) fn open_settings(&mut self) {
        self.return_to_tray_after_settings = false;
        self.open_settings_tab(settings::SettingsTab::QrPrinter);
    }

    pub(super) fn open_settings_tab(&mut self, tab: settings::SettingsTab) {
        self.settings_tab = tab;
        self.show_channel_picker = None;
        self.whats_new_open = false;
        self.manual_input_open = false;
        self.manual_input_just_opened = false;
        self.settings_open = true;
        self.scan_buffer.clear();
        self.test_print = TestPrintStatus::Idle;
        if !self.printers_refreshing {
            self.request_printer_refresh();
        }
    }

    pub(super) fn close_settings(&mut self) {
        self.settings_open = false;
        self.scan_buffer.clear();
        self.save_config_now();
        if self.return_to_tray_after_settings {
            self.return_to_tray_after_settings = false;
            self.hide_to_tray_pending = true;
        }
    }

    pub(super) fn open_whats_new(&mut self) {
        self.settings_open = false;
        self.manual_input_open = false;
        self.manual_input_just_opened = false;
        self.whats_new_open = true;
        self.scan_buffer.clear();
        let since = self.unread_since_version.clone();
        self.whats_new_entries =
            updater::initial_unread_changelogs(since.as_deref(), CURRENT_VERSION);
        self.update_worker.fetch_changelog(
            self.config.github_repo.trim().to_string(),
            since,
            CURRENT_VERSION.to_string(),
        );
    }

    pub(super) fn close_whats_new(&mut self) {
        self.whats_new_open = false;
        self.scan_buffer.clear();
        if self.config.last_seen_version.as_deref() != Some(CURRENT_VERSION) {
            self.config.last_seen_version = Some(CURRENT_VERSION.to_string());
            self.unread_since_version = Some(CURRENT_VERSION.to_string());
            let _ = self.config.save();
        }
    }

    fn open_manual_input(&mut self) {
        if self.settings_open {
            self.close_settings();
        }
        if self.whats_new_open {
            self.close_whats_new();
        }
        self.scan_buffer.clear();
        self.scan_started_at = None;
        self.manual_input_text.clear();
        self.manual_input_open = true;
        self.manual_input_just_opened = true;
    }

    fn close_manual_input(&mut self) {
        self.manual_input_open = false;
        self.manual_input_just_opened = false;
        self.manual_input_text.clear();
        self.scan_buffer.clear();
    }

    pub(super) fn request_printer_refresh(&mut self) {
        self.printers_refreshing = true;
        self.printers_error = None;
        self.print_worker.refresh_printers();
    }

    pub(super) fn send_test_print(&mut self) {
        self.test_print = TestPrintStatus::Sending;
        self.pending_prints.push_back(PrintOrigin::Test);
        self.print_worker
            .print(ScannerStateMachine::test_print_job(), self.config.clone());
    }

    pub(super) fn check_for_updates(&mut self) {
        self.update_phase = UpdatePhase::Checking;
        self.update_worker.check(
            self.config.github_repo.trim().to_string(),
            self.config.update_channel,
            false,
            None,
        );
    }

    pub(super) fn start_update_install(&mut self) {
        if self.installing_update {
            return;
        }
        if let Some(update) = self.available_update.clone() {
            self.installing_update = true;
            self.update_banner_dismissed = false;
            let version = update.version.clone();
            self.update_phase = UpdatePhase::Downloading {
                downloaded: 0,
                total: None,
            };
            self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                UpdateBannerVisual::Downloading { version, pct: None },
            ));
            self.update_worker.install(update);
        }
    }

    /// Creates the Desktop shortcut, recording feedback for the Settings panel.
    pub(super) fn add_desktop_shortcut(&mut self) -> Result<(), String> {
        self.record_shortcut_result(
            installer::create_desktop_shortcut(),
            "Desktop shortcut created.",
        )
    }

    /// Stores a shortcut operation's outcome for display in Settings and passes it through.
    pub(super) fn record_shortcut_result(
        &mut self,
        result: Result<PathBuf, String>,
        success_message: &str,
    ) -> Result<(), String> {
        self.shortcut_feedback = Some(match &result {
            Ok(_) => (false, success_message.to_string()),
            Err(err) => (true, err.clone()),
        });
        result.map(|_| ())
    }

    pub(super) fn save_config_now(&mut self) {
        if self.config_dirty_at.take().is_some() {
            self.postalmate.send(PostalMateCommand::UpdateConfig(
                self.config.postalmate.clone(),
            ));
            match self.config.save() {
                Ok(_) => self.config_error = None,
                Err(err) => {
                    self.config_error = Some(err.clone());
                    if !self.settings_open {
                        self.misc_error = Some(ErrorToast {
                            title: "Settings could not be saved",
                            message: err,
                        });
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Worker events
    // -----------------------------------------------------------------------

    fn poll_workers(&mut self, ctx: &egui::Context, now: Instant) {
        while let Some(event) = self.print_worker.try_recv() {
            match event {
                PrintEvent::PrintSucceeded => {
                    match self.pending_prints.pop_front().unwrap_or(PrintOrigin::Scan) {
                        PrintOrigin::Scan => self.print_error = None,
                        PrintOrigin::Test => self.test_print = TestPrintStatus::Sent,
                    }
                }
                PrintEvent::PrintFailed(message) => {
                    match self.pending_prints.pop_front().unwrap_or(PrintOrigin::Scan) {
                        PrintOrigin::Scan => self.print_error = Some(message),
                        PrintOrigin::Test => self.test_print = TestPrintStatus::Failed(message),
                    }
                }
                PrintEvent::PrintersLoaded(Ok(list)) => {
                    self.printers = list;
                    self.printers_refreshing = false;
                    self.printers_error = None;
                }
                PrintEvent::PrintersLoaded(Err(err)) => {
                    self.printers_refreshing = false;
                    self.printers_error = Some(err);
                }
            }
        }

        while let Some(event) = self.update_worker.try_recv() {
            self.handle_update_event(event, ctx);
        }

        while let Some(event) = self.postalmate.try_recv() {
            self.handle_postalmate_event(event, ctx, now);
        }
    }

    pub(super) fn close_settings_to_tray(&mut self, ctx: &egui::Context) {
        self.settings_open = false;
        self.scan_buffer.clear();
        self.save_config_now();
        self.hide_to_tray(ctx);
    }

    pub(super) fn dismiss_qr_hub_to_dropoff(&mut self, ctx: &egui::Context) {
        self.window_view = WindowView::Hidden;
        self.settings_open = false;
        self.whats_new_open = false;
        self.manual_input_open = false;
        self.manual_input_just_opened = false;
        self.return_to_tray_after_settings = false;
        self.scan_buffer.clear();
        self.save_config_now();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.postalmate
            .send(PostalMateCommand::DismissQrHubToDropOff);
    }

    pub(super) fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.window_view = WindowView::Hidden;
        self.settings_open = false;
        self.whats_new_open = false;
        self.manual_input_open = false;
        self.manual_input_just_opened = false;
        self.return_to_tray_after_settings = false;
        self.scan_buffer.clear();
        self.save_config_now();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.postalmate.send(PostalMateCommand::HideMainWindow);
    }

    fn focus_egui_viewport(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn show_and_focus_window(&self, ctx: &egui::Context) {
        self.focus_egui_viewport(ctx);
        self.postalmate.send(PostalMateCommand::ShowMainWindow);
    }

    fn handle_postalmate_event(
        &mut self,
        event: PostalMateEvent,
        ctx: &egui::Context,
        now: Instant,
    ) {
        match event {
            PostalMateEvent::SummonQrHub => {
                self.return_to_tray_after_settings = false;
                self.from_postalmate_stream_intercept = false;
                self.settings_open = false;
                self.manual_input_open = false;
                self.manual_input_just_opened = false;
                self.whats_new_open = false;
                self.reset_to_home(now);
                self.summoned_from_postalmate = true;
                self.window_view = WindowView::QrHub;
                self.focus_egui_viewport(ctx);
            }
            PostalMateEvent::HideWindow => {
                // Worker already hid the Win32 HWND synchronously via ShowWindow(SW_HIDE).
                // Do NOT queue ViewportCommand::Visible(false) here, otherwise a HideWindow
                // drained when the window wakes up would immediately hide a freshly-summoned
                // QR Hub window!
                self.window_view = WindowView::Hidden;
                self.settings_open = false;
                self.whats_new_open = false;
                self.manual_input_open = false;
                self.manual_input_just_opened = false;
                self.scan_buffer.clear();
            }
            PostalMateEvent::OpenSettings | PostalMateEvent::OpenPostalMateSettings => {
                self.return_to_tray_after_settings = true;
                self.settings_tab = settings::SettingsTab::PostalMate;
                self.show_channel_picker = None;
                self.whats_new_open = false;
                self.manual_input_open = false;
                self.settings_open = false;
                self.scan_buffer.clear();
                self.test_print = TestPrintStatus::Idle;
                if !self.printers_refreshing {
                    self.request_printer_refresh();
                }
                self.window_view = WindowView::Settings;
                self.focus_egui_viewport(ctx);
            }
            PostalMateEvent::CheckForUpdates => {
                self.return_to_tray_after_settings = true;
                self.settings_tab = settings::SettingsTab::Updates;
                self.show_channel_picker = None;
                self.whats_new_open = false;
                self.manual_input_open = false;
                self.settings_open = false;
                self.check_for_updates();
                self.window_view = WindowView::Settings;
                self.focus_egui_viewport(ctx);
            }
            PostalMateEvent::BackgroundUpdateCheck => {
                if self.config.auto_check_updates
                    && !self.installing_update
                    && self.available_update.is_none()
                    && self.update_phase != UpdatePhase::Checking
                {
                    self.update_worker.check(
                        self.config.github_repo.trim().to_string(),
                        self.config.update_channel,
                        true,
                        None,
                    );
                }
            }
            PostalMateEvent::InstallUpdateFromBanner => {
                self.start_update_install();
            }
            PostalMateEvent::ExitRequested => {
                self.allow_exit = true;
                self.save_config_now();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            PostalMateEvent::InterceptedQrScan { raw_payload } => {
                self.summoned_from_postalmate = true;
                self.from_postalmate_stream_intercept = true;
                self.process_submitted_scan(&raw_payload, ctx, now);
                if matches!(self.state.screen(), ScreenState::AwaitingPrompt(_)) {
                    self.window_view = WindowView::QrHub;
                    self.show_and_focus_window(ctx);
                }
            }
            PostalMateEvent::InjectionResult {
                text,
                injected,
                message,
            } => {
                self.last_pm_injection = Some(if injected {
                    (format!("Sent to PostalMate Drop-Off: {text}"), true)
                } else {
                    (format!("Clipboard ready ({message})"), false)
                });
            }
            PostalMateEvent::Status(status) => {
                let dropoff_just_closed =
                    self.postalmate_status.dropoff_open && !status.dropoff_open;
                self.postalmate_status = status;
                // QR Hub only belongs to the Drop-Off screen — if Drop-Off closes, hide QR Hub.
                if dropoff_just_closed && self.window_view == WindowView::QrHub {
                    self.hide_to_tray(ctx);
                }
            }
            PostalMateEvent::ConfigUpdated(pm_cfg) => {
                self.config.postalmate = pm_cfg;
                let _ = self.config.save();
            }
        }
    }

    fn handle_update_event(&mut self, event: UpdateEvent, ctx: &egui::Context) {
        match event {
            UpdateEvent::Checking => {
                if !self.installing_update {
                    self.update_phase = UpdatePhase::Checking;
                }
            }
            // A check that finishes while an install is queued or running must not touch
            // install state (the worker runs commands in order, so this does happen).
            UpdateEvent::UpToDate { .. }
            | UpdateEvent::Available(_)
            | UpdateEvent::Error { .. }
                if self.installing_update => {}
            UpdateEvent::UpToDate { .. } => {
                self.update_phase = UpdatePhase::UpToDate;
                self.available_update = None;
                self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                    UpdateBannerVisual::Hidden,
                ));
            }
            UpdateEvent::Available(update) => {
                self.update_phase = UpdatePhase::Available;
                let version = update.version.clone();
                self.available_update = Some(update);
                self.update_banner_dismissed = false;
                self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                    UpdateBannerVisual::Available {
                        version: version.clone(),
                    },
                ));
                self.postalmate
                    .send(PostalMateCommand::NotifyUpdateAvailable { version });
            }
            UpdateEvent::DownloadProgress { downloaded, total } => {
                self.installing_update = true;
                self.update_phase = UpdatePhase::Downloading { downloaded, total };
                if let Some(version) = self.available_update.as_ref().map(|u| u.version.clone()) {
                    let pct = total
                        .filter(|&t| t > 0)
                        .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u8);
                    self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                        UpdateBannerVisual::Downloading { version, pct },
                    ));
                }
            }
            UpdateEvent::Verifying => {
                self.update_phase = UpdatePhase::Verifying;
                if let Some(version) = self.available_update.as_ref().map(|u| u.version.clone()) {
                    self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                        UpdateBannerVisual::Verifying { version },
                    ));
                }
            }
            UpdateEvent::ReadyToRestart => {
                self.update_phase = UpdatePhase::ReadyToRestart;
                if let Some(version) = self.available_update.as_ref().map(|u| u.version.clone()) {
                    self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                        UpdateBannerVisual::Restarting { version },
                    ));
                }
                self.allow_exit = true;
                self.save_config_now();
                // Tear down hooks, overlays, and tray icon immediately, then guarantee process
                // termination even when the eframe window is hidden in the system tray so the
                // updated executable relaunches cleanly after the admin UAC prompt.
                self.postalmate.send(PostalMateCommand::Shutdown);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    std::process::exit(0);
                });
            }
            UpdateEvent::ChangelogsLoaded(entries) => {
                if !entries.is_empty() {
                    if let Some(current_entry) = entries
                        .iter()
                        .find(|entry| entry.version == CURRENT_VERSION)
                    {
                        let _ = updater::save_cached_changelog(
                            &current_entry.version,
                            &current_entry.notes,
                        );
                    }
                    self.whats_new_entries = entries;
                }
            }
            UpdateEvent::Error { message, silent } => {
                self.update_phase = if silent {
                    UpdatePhase::Idle
                } else {
                    UpdatePhase::Error(message)
                };
            }
            UpdateEvent::InstallFailed(message) => {
                self.installing_update = false;
                self.update_banner_dismissed = false;
                self.update_phase = UpdatePhase::InstallFailed(message);
                if let Some(version) = self.available_update.as_ref().map(|u| u.version.clone()) {
                    self.postalmate.send(PostalMateCommand::SetUpdateBanner(
                        UpdateBannerVisual::Failed { version },
                    ));
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Invisible root-level scan capture engine (SPEC §5.1)
    // -----------------------------------------------------------------------

    fn capture_scan_input(&mut self, ctx: &egui::Context, now: Instant) {
        self.scan_buffer.tick(now);

        let (events, modifiers) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let shortcut_held = modifiers.ctrl || modifiers.command || modifiers.alt;

        for event in events {
            match event {
                Event::Text(text) => {
                    if !shortcut_held {
                        self.scan_buffer.push_str(&text, now);
                    }
                }
                Event::Paste(text) => self.scan_buffer.push_str(&text, now),
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    modifiers: m,
                    ..
                } if !(m.ctrl || m.command || m.alt) => {
                    if let Some(raw) = self.scan_buffer.submit(now) {
                        self.process_submitted_scan(&raw, ctx, now);
                    }
                }
                _ => {}
            }
        }

        if self.scan_buffer.is_empty() {
            self.scan_started_at = None;
        } else if self.scan_started_at.is_none() {
            self.scan_started_at = Some(now);
        }
    }

    fn process_submitted_scan(&mut self, raw: &str, ctx: &egui::Context, now: Instant) {
        if self.whats_new_open {
            self.close_whats_new();
        }
        // SPEC §5.3: every new scan clears the previous scan's error banners.
        self.print_error = None;
        self.misc_error = None;
        self.last_pm_injection = None;
        let effects = self.state.handle_scan(raw);
        self.on_screen_changed(now);
        self.execute_effects(effects, ctx, now, true);
    }

    /// Flushes per-scan visuals whenever the state machine transitions.
    fn on_screen_changed(&mut self, now: Instant) {
        self.screen_changed_at = now;
        self.copied_until = None;
        self.qr_error = None;
        self.clipboard_failed = false;
        self.cached_qr = None;
        self.last_pm_injection = None;
    }

    /// Clears all active scan state and returns the homepage to its initial Ready view.
    fn reset_to_home(&mut self, now: Instant) {
        self.state.reset();
        self.scan_buffer.clear();
        self.on_screen_changed(now);
        self.print_error = None;
        self.misc_error = None;
    }

    /// Returns `true` while scan input is arriving or the QR code is materializing.
    fn is_generating(&self, now: Instant) -> bool {
        !self.scan_buffer.is_empty()
            || self
                .cached_qr
                .as_ref()
                .is_some_and(|qr| !qr.anim.is_finished_at(now))
    }

    /// Executes effects immediately: prints are queued first (zero delay), then clipboard
    /// copy / direct PostalMate injection and QR generation.
    fn execute_effects(
        &mut self,
        effects: Vec<AppEffect>,
        ctx: &egui::Context,
        now: Instant,
        allow_postalmate_inject: bool,
    ) {
        let (prints, others): (Vec<_>, Vec<_>) = effects
            .into_iter()
            .partition(|e| matches!(e, AppEffect::Print { .. }));

        for effect in prints.into_iter().chain(others) {
            match effect {
                AppEffect::Print { job, trigger } => self.dispatch_print(job, trigger),
                AppEffect::CopyToClipboard(text) => {
                    if allow_postalmate_inject
                        && self.config.postalmate.enabled
                        && self.config.postalmate.auto_inject_dropoff
                    {
                        let stay_in_qr_hub = !self.from_postalmate_stream_intercept
                            || !self.config.postalmate.return_focus_after_scan;
                        self.from_postalmate_stream_intercept = false;
                        self.summoned_from_postalmate = false;
                        let set_carrier_ups = self.config.postalmate.auto_set_ups_carrier
                            && should_set_ups_carrier(&text);
                        self.postalmate.send(PostalMateCommand::InjectTracking {
                            text: text.clone(),
                            set_carrier_ups,
                            stay_in_qr_hub,
                        });
                    }
                    match clipboard::copy_text(&text) {
                        Ok(()) => {
                            self.clipboard_failed = false;
                            if !self.last_clipboard_ok() {
                                self.misc_error = None;
                            }
                        }
                        Err(err) => {
                            self.clipboard_failed = true;
                            self.misc_error = Some(ErrorToast {
                                title: CLIPBOARD_TOAST_TITLE,
                                message: err,
                            });
                        }
                    }
                }
                AppEffect::GenerateQr {
                    payload,
                    scan_nonce,
                } => match qr::encode(&payload) {
                    Ok(matrix) => {
                        self.cached_qr = Some(CachedQr {
                            matrix,
                            anim: QrAnimation::new(scan_nonce, now),
                        });
                        self.qr_error = None;
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        self.cached_qr = None;
                        self.qr_error = Some(err);
                    }
                },
            }
        }
    }

    fn dispatch_print(&mut self, job: PrintJob, trigger: PrintTrigger) {
        // Track the origin only for queued jobs so FIFO result matching stays aligned.
        if self
            .print_worker
            .print_with_trigger(job, trigger, self.config.clone())
        {
            self.pending_prints.push_back(PrintOrigin::Scan);
        }
    }

    fn last_clipboard_ok(&self) -> bool {
        !self
            .misc_error
            .as_ref()
            .is_some_and(|t| t.title == CLIPBOARD_TOAST_TITLE)
    }

    // -----------------------------------------------------------------------
    // Frame scheduling helpers
    // -----------------------------------------------------------------------

    /// Focus-trap guard: on the homepage nothing may hold keyboard focus, so a scanner's
    /// trailing `Enter` can never activate a previously clicked control.
    fn release_focus(ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    fn flush_config_if_due(&mut self, ctx: &egui::Context, now: Instant) {
        if let Some(changed_at) = self.config_dirty_at {
            let elapsed = now.saturating_duration_since(changed_at);
            if elapsed >= CONFIG_SAVE_DEBOUNCE {
                self.save_config_now();
            } else {
                ctx.request_repaint_after(CONFIG_SAVE_DEBOUNCE - elapsed);
            }
        }
    }

    fn schedule_wakeups(&mut self, ctx: &egui::Context, now: Instant) {
        if let Some(remaining) = self.scan_buffer.remaining_timeout(now) {
            ctx.request_repaint_after(remaining);
        }
        if let Some(until) = self.copied_until {
            if now < until {
                ctx.request_repaint_after(until - now);
            } else {
                self.copied_until = None;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Footer & banners
    // -----------------------------------------------------------------------

    fn footer(&self, ui: &mut Ui, ctx: &egui::Context) {
        let mut text = footer_label(CURRENT_VERSION, self.config.active_printer());
        if self.config.postalmate.enabled {
            if self.postalmate_status.dropoff_open {
                text.push_str("  \u{2022}  PostalMate Drop-Off Active");
            } else if self.postalmate_status.postalmate_running {
                text.push_str("  \u{2022}  PostalMate Linked");
            }
        }
        let issue_url = updater::issues_url(&self.config.github_repo);
        Frame::new()
            .fill(WINDOW_BG)
            .inner_margin(Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_font = font_semibold(10.5);
                        let btn_w = text_button_width(ui, "Report an Issue", btn_font.clone(), 9.0);
                        let btn_style = ButtonStyle::solid(GRAY_150, GRAY_300, TEXT_BODY)
                            .with_stroke(GRAY_400)
                            .with_radius(10);
                        if flat_button(
                            ui,
                            egui::vec2(btn_w, 20.0),
                            "Report an Issue",
                            btn_font,
                            btn_style,
                        )
                        .on_hover_text(issue_url.as_str())
                        .clicked()
                        {
                            ctx.open_url(egui::OpenUrl::new_tab(issue_url.clone()));
                        }

                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(label(text, font_regular(10.0), FOOTER).truncate());
                        });
                    });
                });
            });
    }

    fn update_banner_visible(&self) -> bool {
        if self.installing_update || self.update_phase == UpdatePhase::ReadyToRestart {
            return true;
        }
        self.available_update.is_some() && !self.update_banner_dismissed
    }

    fn show_banners(&mut self, ctx: &egui::Context) {
        let show_update = self.update_banner_visible();
        if !show_update
            && !self.installed_banner_visible
            && self.print_error.is_none()
            && self.misc_error.is_none()
        {
            return;
        }

        let mut actions: Vec<BannerAction> = Vec::new();
        egui::TopBottomPanel::top("top_banners")
            .frame(Frame::new().fill(WINDOW_BG).inner_margin(Margin {
                left: 0,
                right: 0,
                top: 10,
                bottom: 0,
            }))
            .show_separator_line(false)
            .resizable(false)
            .show(ctx, |ui| {
                centered_column(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if show_update {
                        self.update_banner(ui, &mut actions);
                    }
                    if self.installed_banner_visible {
                        installed_banner(ui, &mut actions);
                    }
                    if let Some(message) = &self.print_error {
                        error_toast(
                            ui,
                            "Print failed",
                            message,
                            true,
                            &mut actions,
                            BannerAction::DismissPrintError,
                        );
                    }
                    if let Some(toast) = &self.misc_error {
                        error_toast(
                            ui,
                            toast.title,
                            &toast.message,
                            false,
                            &mut actions,
                            BannerAction::DismissMiscError,
                        );
                    }
                });
            });

        for action in actions {
            match action {
                BannerAction::InstallUpdate => self.start_update_install(),
                BannerAction::DismissUpdate => self.update_banner_dismissed = true,
                BannerAction::AddDesktopShortcut => match self.add_desktop_shortcut() {
                    Ok(()) => self.installed_banner_visible = false,
                    Err(message) => {
                        self.misc_error = Some(ErrorToast {
                            title: "Shortcut failed",
                            message,
                        });
                    }
                },
                BannerAction::DismissInstalled => self.installed_banner_visible = false,
                BannerAction::OpenSettings => self.open_settings(),
                BannerAction::DismissPrintError => self.print_error = None,
                BannerAction::DismissMiscError => self.misc_error = None,
            }
        }
    }

    fn update_banner(&self, ui: &mut Ui, actions: &mut Vec<BannerAction>) {
        let version = self
            .available_update
            .as_ref()
            .map(|u| u.version.clone())
            .unwrap_or_default();

        Frame::new()
            .fill(UPDATE_BG)
            .stroke(Stroke::new(1.0_f32, UPDATE_BORDER))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let row_h = 28.0;
                ui.horizontal(|ui| {
                    ui.set_min_height(row_h);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        match &self.update_phase {
                            UpdatePhase::Downloading { downloaded, total } => {
                                ui.add(download_progress_bar(*downloaded, *total, 110.0));
                                banner_text(ui, &format!("Downloading update v{version}\u{2026}"));
                            }
                            UpdatePhase::Verifying => {
                                ui.add(egui::Spinner::new().size(14.0).color(NAVY));
                                banner_text(ui, "Verifying SHA-256 checksum\u{2026}");
                            }
                            UpdatePhase::ReadyToRestart => {
                                banner_text(ui, "Update installed \u{2014} restarting\u{2026}");
                            }
                            UpdatePhase::InstallFailed(message) => {
                                if close_icon_button(ui, 22.0, UPDATE_TEXT, UPDATE_BORDER)
                                    .on_hover_text("Dismiss")
                                    .clicked()
                                {
                                    actions.push(BannerAction::DismissUpdate);
                                }
                                if banner_button(ui, "Retry").clicked() {
                                    actions.push(BannerAction::InstallUpdate);
                                }
                                banner_text(ui, &format!("Update failed: {message}"))
                                    .on_hover_text(message.as_str());
                            }
                            _ => {
                                if close_icon_button(ui, 22.0, UPDATE_TEXT, UPDATE_BORDER)
                                    .on_hover_text("Later")
                                    .clicked()
                                {
                                    actions.push(BannerAction::DismissUpdate);
                                }
                                if banner_button(ui, "Update & Restart").clicked() {
                                    actions.push(BannerAction::InstallUpdate);
                                }
                                banner_text(ui, &format!("Update available: v{version}"));
                            }
                        }
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Homepage card
    // -----------------------------------------------------------------------

    fn show_home(&mut self, ctx: &egui::Context, now: Instant) {
        let mut actions: Vec<CardAction> = Vec::new();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(WINDOW_BG))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("home_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(18.0);
                        centered_column(ui, |ui| self.card(ui, ctx, now, &mut actions));
                        ui.add_space(12.0);
                        self.footer(ui, ctx);
                    });
            });

        for action in actions {
            match action {
                CardAction::OpenSettings => self.open_settings(),
                CardAction::Confirm(yes) => {
                    let effects = self.state.confirm_prompt(yes);
                    self.on_screen_changed(now);
                    self.execute_effects(effects, ctx, now, true);
                }
                CardAction::Override => {
                    let effects = self.state.trigger_override();
                    self.on_screen_changed(now);
                    self.execute_effects(effects, ctx, now, false);
                }
                CardAction::CopyAll => {
                    let effects = self.state.trigger_copy_all();
                    if !effects.is_empty() {
                        self.execute_effects(effects, ctx, now, false);
                        if self.last_clipboard_ok() {
                            self.copied_until = Some(now + COPIED_FEEDBACK);
                            ctx.request_repaint_after(COPIED_FEEDBACK);
                        }
                    }
                }
                CardAction::Reprint => {
                    let effects = self.state.trigger_reprint();
                    self.execute_effects(effects, ctx, now, false);
                }
                CardAction::Reset => self.reset_to_home(now),
            }
        }
    }

    fn card(&self, ui: &mut Ui, ctx: &egui::Context, now: Instant, actions: &mut Vec<CardAction>) {
        let card_frame = Frame::new()
            .fill(WHITE)
            .stroke(Stroke::new(1.0_f32, CARD_STROKE))
            .corner_radius(12)
            .shadow(Shadow {
                offset: [0, 4],
                blur: 14,
                spread: 0,
                color: Color32::from_black_alpha(22),
            })
            .inner_margin(Margin::symmetric(24, 26));

        let response = card_frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            ui.vertical_centered(|ui| {
                self.brand_header(ui);
                let show_reset = !matches!(self.state.screen(), ScreenState::Ready);
                if status_pill(ui, self.is_generating(now), show_reset) {
                    actions.push(CardAction::Reset);
                }
                if self.config.active_printer().is_none() {
                    ui.add_space(10.0);
                    if printer_notice(ui) {
                        actions.push(CardAction::OpenSettings);
                    }
                }
                self.state_content(ui, ctx, now, actions);
                counter_instructions(ui, ctx);
            });
        });

        // Settings gear overlaid in the card's top-right corner.
        let card_rect = response.response.rect;
        let gear_rect = egui::Rect::from_center_size(
            egui::pos2(card_rect.right() - 24.0, card_rect.top() + 24.0),
            Vec2::splat(30.0),
        );
        let gear = ui
            .interact(gear_rect, ui.id().with("settings_gear"), Sense::CLICK)
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Settings");
        if ui.is_rect_visible(gear_rect) {
            let hovered = gear.hovered();
            let painter = ui.painter();
            if hovered {
                painter.circle_filled(gear_rect.center(), 15.0, GRAY_150);
            }
            paint_gear(
                painter,
                gear_rect.center(),
                9.5,
                if hovered { NAVY } else { MUTED },
                if hovered { GRAY_150 } else { WHITE },
            );
        }
        if gear.clicked() {
            actions.push(CardAction::OpenSettings);
        }
    }

    fn brand_header(&self, ui: &mut Ui) {
        if let Some(tex) = &self.brand_logo {
            let tex_size = tex.size_vec2();
            let target_h = 44.0_f32;
            let aspect = if tex_size.y > 0.0 {
                tex_size.x / tex_size.y
            } else {
                3.52
            };
            let max_w = (ui.available_width() - 48.0).max(120.0);
            let mut size = egui::vec2(target_h * aspect, target_h);
            if size.x > max_w {
                size *= max_w / size.x;
            }
            ui.add(egui::Image::new((tex.id(), size)));
        } else {
            let logo_font = font_bold_italic(28.0);
            let synthetic_italics = !self.fonts.true_bold_italic;
            let mut job = LayoutJob::default();
            for (text, color) in [("Postal", NAVY), ("Annex", BRAND_RED), ("+", NAVY)] {
                let mut format = text_format(logo_font.clone(), color, -1.0);
                format.italics = synthetic_italics;
                job.append(text, 0.0, format);
            }
            ui.add(Label::new(job).selectable(false));
        }
        ui.add_space(6.0);

        let (rule, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 2.0), Sense::hover());
        ui.painter().rect_filled(rule, 0.0, NAVY);
        ui.add_space(6.0);

        let sub = LayoutJob::single_section(
            "QR CODE SCANNING HUB".to_owned(),
            text_format(font_semibold(11.0), MUTED, 2.0),
        );
        ui.add(Label::new(sub).selectable(false));
        ui.add_space(20.0);
    }

    fn state_content(
        &self,
        ui: &mut Ui,
        ctx: &egui::Context,
        now: Instant,
        actions: &mut Vec<CardAction>,
    ) {
        let screen = self.state.screen();
        let blink_visible = || {
            let (visible, until) =
                blink_phase(now.saturating_duration_since(self.screen_changed_at));
            ctx.request_repaint_after(until);
            visible
        };

        match screen {
            ScreenState::Ready => {
                if !self.scan_buffer.is_empty() {
                    ui.add_space(16.0);
                    self.qr_scanning_preview(ui, ctx, now);
                }
            }
            ScreenState::AwaitingPrompt(kind) => {
                let question = match kind {
                    PromptKind::HappyReturn { .. } => HAPPY_RETURN_QUESTION,
                    PromptKind::CustomerPacked { .. } => CUSTOMER_PACKED_QUESTION,
                };
                ui.add_space(16.0);
                if let Some(yes) = prompt_box(ui, question) {
                    actions.push(CardAction::Confirm(yes));
                }
            }
            ScreenState::HappyReturnNote => {
                ui.add_space(16.0);
                boxed(
                    ui,
                    NOTE_BG,
                    Stroke::new(1.0_f32, YELLOW),
                    6,
                    Margin::symmetric(12, 9),
                    |ui| {
                        wrapped(ui, HAPPY_RETURN_NOTE, font_bold(13.0), NOTE_TEXT);
                    },
                );
            }
            ScreenState::PackingMaterialsNotice => {
                ui.add_space(16.0);
                let visible = blink_visible();
                boxed(
                    ui,
                    DANGER_BG,
                    Stroke::new(2.0_f32, DANGER_BORDER),
                    8,
                    Margin::same(18),
                    |ui| {
                        blinking_title(ui, "NOTICE", RED, visible);
                        ui.add_space(4.0);
                        wrapped(ui, PACKING_NOTICE, font_bold(15.0), DANGER_TEXT);
                    },
                );
            }
            ScreenState::UnrecognizedWarning { .. } => {
                ui.add_space(16.0);
                let visible = blink_visible();
                boxed(
                    ui,
                    NOTE_BG,
                    Stroke::new(2.0_f32, YELLOW),
                    8,
                    Margin::same(18),
                    |ui| {
                        blinking_title(ui, "WARNING!", AMBER_TEXT, visible);
                        ui.add_space(4.0);
                        wrapped(ui, UNRECOGNIZED_WARNING, font_bold(15.0), NOTE_TEXT);
                    },
                );
                ui.add_space(14.0);
                let style =
                    ButtonStyle::solid(YELLOW, YELLOW_HOVER, TEXT_DARK).with_stroke(YELLOW_HOVER);
                if flat_button(
                    ui,
                    egui::vec2(ui.available_width(), 44.0),
                    "Force Print (Override)",
                    font_bold(14.0),
                    style,
                )
                .clicked()
                {
                    actions.push(CardAction::Override);
                }
            }
            ScreenState::LabelReady {
                payload,
                header,
                badge,
                ..
            } => {
                ui.add_space(16.0);
                if self.clipboard_failed {
                    alert_badge(
                        ui,
                        &AlertBadge::Danger {
                            text:
                                "Nothing was copied (clipboard busy). Click Copy All to try again."
                                    .to_string(),
                        },
                    );
                    ui.add_space(18.0);
                } else if let Some(badge) = &badge {
                    alert_badge(ui, badge);
                    ui.add_space(10.0);
                } else {
                    ui.add_space(4.0);
                }
                if let Some((msg, ok)) = &self.last_pm_injection {
                    let pm_badge = if *ok {
                        AlertBadge::Green {
                            text: format!("\u{2713} {msg}"),
                        }
                    } else {
                        AlertBadge::Yellow { text: msg.clone() }
                    };
                    alert_badge(ui, &pm_badge);
                    ui.add_space(12.0);
                } else if badge.is_some() {
                    ui.add_space(8.0);
                }
                if let Some(header) = header.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
                    let job = LayoutJob::single_section(
                        header.to_uppercase(),
                        text_format(font_bold(22.0), TEXT_DARK, 0.5),
                    );
                    ui.add(Label::new(job).wrap().selectable(false));
                    ui.add_space(12.0);
                }
                self.qr_preview(ui, ctx, now);
                ui.add_space(16.0);
                if self.raw_data_box(ui, payload, now) {
                    actions.push(CardAction::CopyAll);
                }
                ui.add_space(14.0);
                if flat_button(
                    ui,
                    egui::vec2(ui.available_width(), 38.0),
                    "Reprint Last Label",
                    font_semibold(14.0),
                    secondary_button_style(),
                )
                .clicked()
                {
                    actions.push(CardAction::Reprint);
                }
            }
        }
    }

    /// 300 x 300 QR preview with the block-assembly materialization animation (SPEC §6.2).
    fn qr_preview(&self, ui: &mut Ui, ctx: &egui::Context, now: Instant) {
        let size = ui.available_width().min(QR_PREVIEW_SIZE).floor();
        let (alloc, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        let ppp = ctx.pixels_per_point();
        let min = egui::pos2(
            snap_to_pixel(alloc.min.x, ppp),
            snap_to_pixel(alloc.min.y, ppp),
        );
        let rect = egui::Rect::from_min_size(min, Vec2::splat(size));

        if !ui.is_rect_visible(rect) {
            // Still keep the animation clock moving so it finishes promptly when scrolled back.
            if let Some(cached) = &self.cached_qr {
                if !cached.anim.is_finished_at(now) {
                    ctx.request_repaint();
                }
            }
            return;
        }

        ui.painter().rect(
            rect,
            0.0,
            WHITE,
            Stroke::new(1.0_f32, GRAY_200),
            StrokeKind::Outside,
        );
        let painter = ui.painter_at(rect);

        if !self.scan_buffer.is_empty() {
            self.paint_scanning_effect(ctx, &painter, rect, now);
            return;
        }

        let Some(cached) = &self.cached_qr else {
            if let Some(err) = &self.qr_error {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "QR preview unavailable",
                    font_semibold(13.0),
                    MUTED,
                );
                painter.text(
                    rect.center() + Vec2::new(0.0, 18.0),
                    Align2::CENTER_CENTER,
                    err,
                    font_regular(11.0),
                    MUTED,
                );
            }
            return;
        };

        let width = cached.matrix.width;
        let total_modules = width + 2 * QUIET_ZONE_MODULES;
        let cell = size / total_modules as f32;
        let quiet = QUIET_ZONE_MODULES as f32;
        let elapsed = cached.anim.elapsed_secs(now);
        let mut mesh = Mesh::default();

        if !QrAnimation::is_finished_elapsed(elapsed) {
            let origin = rect.min + Vec2::splat(quiet * cell);
            for (row, col) in cached.matrix.dark_modules() {
                let st = animation::module_state(row, col, width, cached.anim.scan_nonce, elapsed);
                if st.alpha == 0 || st.scale <= 0.0 {
                    continue;
                }
                let center = origin
                    + Vec2::new(
                        (col as f32 + 0.5) * cell + st.offset_x_px,
                        (row as f32 + 0.5) * cell + st.offset_y_px,
                    );
                mesh.add_colored_rect(
                    egui::Rect::from_center_size(center, Vec2::splat(cell * st.scale)),
                    Color32::from_rgba_unmultiplied(0, 0, 0, st.alpha),
                );
            }
            ctx.request_repaint();
        } else {
            // Final state: pixel-snapped edges shared by neighbours, no anti-aliasing
            // feathering (plain mesh quads) => zero hairlines, pure #000000, no repaints.
            let edge_x = |i: usize| snap_to_pixel(rect.min.x + (i as f32 + quiet) * cell, ppp);
            let edge_y = |i: usize| snap_to_pixel(rect.min.y + (i as f32 + quiet) * cell, ppp);
            for (row, col) in cached.matrix.dark_modules() {
                mesh.add_colored_rect(
                    egui::Rect::from_min_max(
                        egui::pos2(edge_x(col), edge_y(row)),
                        egui::pos2(edge_x(col + 1), edge_y(row + 1)),
                    ),
                    Color32::BLACK,
                );
            }
        }
        painter.add(Shape::mesh(mesh));
    }

    /// 300 x 300 placeholder box shown while a scan is actively streaming in on the home screen.
    fn qr_scanning_preview(&self, ui: &mut Ui, ctx: &egui::Context, now: Instant) {
        let size = ui.available_width().min(QR_PREVIEW_SIZE).floor();
        let (alloc, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        let ppp = ctx.pixels_per_point();
        let min = egui::pos2(
            snap_to_pixel(alloc.min.x, ppp),
            snap_to_pixel(alloc.min.y, ppp),
        );
        let rect = egui::Rect::from_min_size(min, Vec2::splat(size));
        if !ui.is_rect_visible(rect) {
            ctx.request_repaint();
            return;
        }
        ui.painter().rect(
            rect,
            0.0,
            WHITE,
            Stroke::new(1.0_f32, GRAY_200),
            StrokeKind::Outside,
        );
        let painter = ui.painter_at(rect);
        self.paint_scanning_effect(ctx, &painter, rect, now);
    }

    /// Shimmering block-assembly prelude shown while characters are streaming in ("Generating Code").
    /// Uses the same 29x29 module grid and quiet zone so it leads cleanly into the real QR creation effect.
    fn paint_scanning_effect(
        &self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        now: Instant,
    ) {
        const GRID: usize = 29;
        let total_modules = GRID + 2 * QUIET_ZONE_MODULES;
        let cell = rect.width() / total_modules as f32;
        let quiet = QUIET_ZONE_MODULES as f32;
        let origin = rect.min + Vec2::splat(quiet * cell);
        let elapsed = self
            .scan_started_at
            .map(|t| now.saturating_duration_since(t).as_secs_f32())
            .unwrap_or(0.0);

        let half = (GRID - 1) as f32 * 0.5;
        let max_dist = (half * half * 2.0).sqrt().max(1.0);
        let sweep_y = ((elapsed * 1.45) % 1.35) - 0.175;
        let mut mesh = Mesh::default();

        for row in 0..GRID {
            for col in 0..GRID {
                let is_finder = is_qr_finder_module(row, col, GRID);
                let h = scan_cell_hash(row, col);
                let unit = ((h >> 40) as f32) / ((1u32 << 24) as f32);

                if !is_finder && unit < 0.54 {
                    continue;
                }

                let dx = col as f32 - half;
                let dy = row as f32 - half;
                let dist = (dx * dx + dy * dy).sqrt();
                let d = (dist / max_dist).clamp(0.0, 1.0);

                let phase = elapsed * 6.5 - d * 4.2 + unit * std::f32::consts::TAU;
                let pulse = 0.5 + 0.5 * phase.sin();

                let row_norm = row as f32 / (GRID - 1) as f32;
                let sweep = (1.0 - ((row_norm - sweep_y).abs() / 0.16)).clamp(0.0, 1.0);

                let (scale, alpha, drift_px) = if is_finder {
                    let s = 0.72 + 0.24 * pulse;
                    let a = (95.0 + 95.0 * pulse + 45.0 * sweep).min(235.0) as u8;
                    (s, a, (1.0 - pulse) * 2.2)
                } else {
                    let s = (0.35 + 0.60 * pulse + 0.15 * sweep).min(0.98);
                    let a = (32.0 + 110.0 * pulse + 75.0 * sweep).min(215.0) as u8;
                    (s, a, (1.0 - pulse) * 4.0)
                };

                let angle = if dist > 1e-4 {
                    dy.atan2(dx)
                } else {
                    unit * std::f32::consts::TAU
                };
                let center = origin
                    + Vec2::new(
                        (col as f32 + 0.5) * cell + angle.cos() * drift_px,
                        (row as f32 + 0.5) * cell + angle.sin() * drift_px,
                    );
                let color = if sweep > 0.45 && !is_finder {
                    Color32::from_rgba_unmultiplied(0x00, 0x33, 0x66, alpha)
                } else {
                    Color32::from_rgba_unmultiplied(0x1e, 0x29, 0x3b, alpha)
                };
                mesh.add_colored_rect(
                    egui::Rect::from_center_size(center, Vec2::splat(cell * scale)),
                    color,
                );
            }
        }
        painter.add(Shape::mesh(mesh));
        ctx.request_repaint();
    }

    /// Raw scanned data box with the overlaid "Copy All" button. Returns `true` on click.
    fn raw_data_box(&self, ui: &mut Ui, payload: &str, now: Instant) -> bool {
        let response = Frame::new()
            .fill(GRAY_200)
            .stroke(Stroke::new(1.0_f32, GRAY_400))
            .corner_radius(6)
            .inner_margin(Margin {
                left: 12,
                right: 84,
                top: 10,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(22.0);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ScrollArea::vertical()
                        .id_salt("raw_payload_scroll")
                        .max_height(58.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(label(payload, font_mono(12.0), TEXT_BODY).wrap());
                        });
                });
            });

        let box_rect = response.response.rect;
        let copied = self.copied_until.is_some_and(|until| now < until);
        let (btn_label, style) = if copied {
            (
                "Copied!",
                ButtonStyle::solid(GREEN, GREEN, WHITE)
                    .with_stroke(GREEN)
                    .with_radius(4),
            )
        } else {
            (
                "Copy All",
                ButtonStyle::solid(WHITE, GRAY_300, TEXT_BODY)
                    .with_stroke(GRAY_400)
                    .with_radius(4),
            )
        };
        let btn_w = 68.0;
        let btn_rect = egui::Rect::from_min_size(
            egui::pos2(box_rect.right() - 8.0 - btn_w, box_rect.top() + 8.0),
            egui::vec2(btn_w, 24.0),
        );
        overlay_button(
            ui,
            btn_rect,
            ui.id().with("copy_all"),
            btn_label,
            font_bold(11.5),
            style,
        )
        .clicked()
    }

    /// Debug/troubleshooting modal opened with Shift+F1 so a payload can be typed or pasted
    /// without the 1-second scan-buffer cutoff and submitted on Enter.
    fn show_manual_input_modal(&mut self, ctx: &egui::Context, now: Instant) {
        let mut should_close = false;
        let mut submit_requested = false;

        let modal_response = Modal::new(Id::new("manual_qr_input_modal"))
            .backdrop_color(Color32::from_black_alpha(110))
            .frame(modal_frame())
            .show(ctx, |ui| {
                ui.set_width(MODAL_WIDTH - 40.0);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 10.0);

                ui.horizontal(|ui| {
                    ui.add(label("Manual QR Input", font_bold(18.0), NAVY));
                    Frame::new()
                        .fill(READY_BG)
                        .stroke(Stroke::new(1.0_f32, READY_BORDER))
                        .corner_radius(10)
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.add(label("Shift+F1", font_bold(11.0), NAVY));
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_icon_button(ui, 26.0, MUTED, GRAY_150)
                            .on_hover_text("Close (Esc)")
                            .clicked()
                        {
                            should_close = true;
                        }
                    });
                });

                ui.add(egui::Separator::default().spacing(6.0));

                ui.add(
                    label(
                        "Type or paste a QR payload, then press Enter to generate.",
                        font_regular(12.5),
                        MUTED,
                    )
                    .wrap(),
                );

                let edit_resp = ui.add(
                    TextEdit::singleline(&mut self.manual_input_text)
                        .id(Id::new("manual_qr_text_edit"))
                        .font(font_mono(13.0))
                        .desired_width(ui.available_width())
                        .hint_text("e.g. UNPK-1Z123456789_1031")
                        .lock_focus(true),
                );

                if self.manual_input_just_opened {
                    edit_resp.request_focus();
                    self.manual_input_just_opened = false;
                }

                let enter_pressed = ctx.input(|i| {
                    i.key_pressed(Key::Enter)
                        && !(i.modifiers.ctrl || i.modifiers.command || i.modifiers.alt)
                });
                if enter_pressed {
                    submit_requested = true;
                }

                let can_submit = normalize_manual_input(&self.manual_input_text).is_some();
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_font = font_semibold(13.0);
                        let gen_w = text_button_width(ui, "Generate", btn_font.clone(), 16.0);
                        let gen_style = if can_submit {
                            ButtonStyle::solid(NAVY, NAVY_HOVER, WHITE).with_radius(6)
                        } else {
                            ButtonStyle::solid(GRAY_300, GRAY_300, MUTED).with_radius(6)
                        };
                        if flat_button(
                            ui,
                            egui::vec2(gen_w, 32.0),
                            "Generate",
                            btn_font.clone(),
                            gen_style,
                        )
                        .clicked()
                            && can_submit
                        {
                            submit_requested = true;
                        }

                        let cancel_w = text_button_width(ui, "Cancel", btn_font.clone(), 14.0);
                        if flat_button(
                            ui,
                            egui::vec2(cancel_w, 32.0),
                            "Cancel",
                            btn_font,
                            secondary_button_style(),
                        )
                        .clicked()
                        {
                            should_close = true;
                        }
                    });
                });
            });

        if submit_requested {
            if let Some(raw) = normalize_manual_input(&self.manual_input_text) {
                self.close_manual_input();
                self.process_submitted_scan(&raw, ctx, now);
                return;
            }
        }

        if should_close || modal_response.should_close() {
            self.close_manual_input();
        }
    }
}

const CLIPBOARD_TOAST_TITLE: &str = "Clipboard copy failed";

impl eframe::App for ScannerApp {
    /// Flushes debounced settings edits so closing the window right after a change keeps it.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config_now();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(WINDOW_BG).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();

        self.poll_workers(ctx, now);

        // Close-to-tray on Windows: OS-level Alt+F4 / close requests hide the window instead
        // of terminating Postal Pro. Only Tray -> Exit Postal Pro or Auto-Update sets `allow_exit`.
        if cfg!(windows) && ctx.input(|i| i.viewport().close_requested()) && !self.allow_exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            match self.window_view {
                WindowView::QrHub => self.dismiss_qr_hub_to_dropoff(ctx),
                WindowView::Settings | WindowView::Hidden => self.hide_to_tray(ctx),
            }
            return;
        }

        if cfg!(windows) && self.window_view == WindowView::Hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.postalmate.send(PostalMateCommand::HideMainWindow);
            self.flush_config_if_due(ctx, now);
            return;
        }

        // Decoupled standalone Postal Pro Settings window (no QR Hub behind it).
        if self.window_view == WindowView::Settings {
            if chrome::show(ctx, "Postal Pro \u{2014} Settings") {
                self.hide_to_tray(ctx);
                return;
            }
            settings::show_standalone(self, ctx, now);
            if self.whats_new_open {
                whats_new::show(self, ctx);
            }
            self.flush_config_if_due(ctx, now);
            return;
        }

        // QR Hub view (summoned exclusively from PostalMate's Drop-Off screen).
        // Shift+F1 toggles the manual QR input modal for debugging and troubleshooting.
        if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F1)) {
            if self.manual_input_open {
                self.close_manual_input();
            } else {
                self.open_manual_input();
            }
        }

        // Ephemeral QR Hub: pressing Esc (when no sub-modal is open) immediately closes
        // QR Hub and returns focus straight back to PostalMate's Drop-Off screen.
        if !self.settings_open
            && !self.manual_input_open
            && !self.whats_new_open
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.dismiss_qr_hub_to_dropoff(ctx);
            return;
        }

        // Settings and Manual QR Input pause invisible scan capture; a scan closes What's New instead.
        let capture_paused = self.settings_open || self.manual_input_open;
        if !capture_paused {
            Self::release_focus(ctx);
            // Fast Y / N keyboard confirmation when a Customer Packed or Happy Return prompt is open.
            if matches!(self.state.screen(), ScreenState::AwaitingPrompt(_))
                && self.scan_buffer.is_empty()
            {
                let prompt_choice = ctx.input_mut(|i| {
                    if i.consume_key(Modifiers::NONE, Key::Y) {
                        Some(true)
                    } else if i.consume_key(Modifiers::NONE, Key::N) {
                        Some(false)
                    } else {
                        None
                    }
                });
                if let Some(yes) = prompt_choice {
                    let effects = self.state.confirm_prompt(yes);
                    self.on_screen_changed(now);
                    self.execute_effects(effects, ctx, now, true);
                } else {
                    self.capture_scan_input(ctx, now);
                }
            } else {
                self.capture_scan_input(ctx, now);
            }
        }

        if chrome::show(ctx, "Postal Pro \u{2014} QR Hub") {
            self.dismiss_qr_hub_to_dropoff(ctx);
            return;
        }
        self.show_banners(ctx);
        self.show_home(ctx, now);

        if self.settings_open {
            settings::show(self, ctx, now);
        }
        if self.whats_new_open {
            whats_new::show(self, ctx);
        }
        if self.manual_input_open {
            self.show_manual_input_modal(ctx, now);
        }
        if !self.settings_open && !self.manual_input_open {
            Self::release_focus(ctx);
        }

        if cfg!(windows) && self.hide_to_tray_pending {
            self.hide_to_tray_pending = false;
            self.hide_to_tray(ctx);
        }

        self.flush_config_if_due(ctx, now);
        self.schedule_wakeups(ctx, now);
    }
}

// ---------------------------------------------------------------------------
// Stateless homepage pieces
// ---------------------------------------------------------------------------

fn normalize_manual_input(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|&ch| ch != '\r' && ch != '\n').collect();
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn should_auto_open_whats_new(
    just_updated: bool,
    had_existing_config: bool,
    last_seen_version: Option<&str>,
    current_version: &str,
) -> bool {
    just_updated || (had_existing_config && last_seen_version != Some(current_version))
}

fn footer_label(version: &str, active_printer: Option<&str>) -> String {
    let printer = active_printer.map_or_else(
        || "No Printer Configured".to_string(),
        |p| format!("Printer: {p}"),
    );
    format!("Postal Pro v{version}  \u{2022}  {printer}")
}

/// Lays out `add` in a horizontally centered column matching the card width.
fn centered_column<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let available = ui.available_width();
    let width = card_width(available);
    let side = ((available - width) * 0.5).max(0.0).floor();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

/// Centered, wrapped, non-selectable label.
fn wrapped(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) {
    ui.add(label(text, font, color).wrap());
}

fn blinking_title(ui: &mut Ui, text: &str, color: Color32, visible: bool) {
    let color = if visible { color } else { Color32::TRANSPARENT };
    wrapped(ui, text, font_bold(18.0), color);
}

fn status_pill_label(is_generating: bool) -> &'static str {
    if is_generating {
        "Generating Code"
    } else {
        "Ready to Scan"
    }
}

const BRAND_LOGO_PNG: &[u8] = include_bytes!("../../assets/postalannex-logo.png");

fn is_qr_finder_module(row: usize, col: usize, size: usize) -> bool {
    let in_finder = |r: usize, c: usize, r0: usize, c0: usize| -> bool {
        if r < r0 || r >= r0 + 7 || c < c0 || c >= c0 + 7 {
            return false;
        }
        let dr = r - r0;
        let dc = c - c0;
        dr == 0 || dr == 6 || dc == 0 || dc == 6 || ((2..=4).contains(&dr) && (2..=4).contains(&dc))
    };
    in_finder(row, col, 0, 0)
        || in_finder(row, col, 0, size - 7)
        || in_finder(row, col, size - 7, 0)
}

fn scan_cell_hash(row: usize, col: usize) -> u64 {
    let mut x = ((row as u64).wrapping_mul(0x517c_c1b7_2722_0a95))
        ^ ((col as u64).wrapping_mul(0x2545_f491_4f6c_dd1d))
        ^ 0x9e37_79b9_7f4a_7c15;
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn load_brand_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(BRAND_LOGO_PNG));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let image = match info.color_type {
        png::ColorType::Rgba => egui::ColorImage::from_rgba_unmultiplied(
            [info.width as usize, info.height as usize],
            bytes,
        ),
        png::ColorType::Rgb => {
            egui::ColorImage::from_rgb([info.width as usize, info.height as usize], bytes)
        }
        _ => return None,
    };
    Some(ctx.load_texture(
        "postalannex_brand_logo",
        image,
        egui::TextureOptions::LINEAR,
    ))
}

/// Draws a crisp clockwise reload-loop icon centered at `center` with radius `r`.
fn paint_reload_icon(painter: &egui::Painter, center: egui::Pos2, r: f32, color: Color32) {
    let start = 0.35_f32;
    let end = std::f32::consts::TAU - 0.55_f32;
    let segments = 24;
    let points: Vec<egui::Pos2> = (0..=segments)
        .map(|i| {
            let t = i as f32 / segments as f32;
            let a = start + t * (end - start);
            egui::pos2(center.x + r * a.cos(), center.y + r * a.sin())
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.8_f32, color)));

    // Arrowhead at the end of the clockwise arc.
    let radial = egui::vec2(end.cos(), end.sin());
    let tangent = egui::vec2(-end.sin(), end.cos());
    let tip = center + radial * r + tangent * 1.4;
    let base = tip - tangent * 4.6;
    let wing_out = base + radial * 2.8;
    let wing_in = base - radial * 2.8;
    painter.add(Shape::convex_polygon(
        vec![tip, wing_out, wing_in],
        color,
        Stroke::NONE,
    ));
}

/// Top scanner status pill — green "Ready to Scan" when idle, yellow "Generating Code" while scanning/animating.
/// When `show_reset` is true, renders a compact rounded-square reload button on the right side and returns `true` if clicked.
fn status_pill(ui: &mut Ui, is_generating: bool, show_reset: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let painter = ui.painter();
    let (bg, border, dot, text_color, halo_inner, halo_outer) = if is_generating {
        (
            Color32::from_rgb(0xff, 0xf9, 0xe6),
            Color32::from_rgb(0xf5, 0xcf, 0x5c),
            YELLOW,
            NOTE_TEXT,
            0.38,
            0.20,
        )
    } else {
        (READY_BG, READY_BORDER, GREEN, NAVY, 0.30, 0.16)
    };
    painter.rect(
        rect,
        8.0,
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let galley = painter.layout_no_wrap(
        status_pill_label(is_generating).to_owned(),
        font_bold(17.0),
        text_color,
    );
    let halo_r = 9.0;
    let gap = 10.0;
    let total = 2.0 * halo_r + gap + galley.size().x;
    let x0 = rect.center().x - total * 0.5;
    let dot_center = egui::pos2(x0 + halo_r, rect.center().y);
    painter.circle_filled(dot_center, halo_r, dot.gamma_multiply(halo_outer));
    painter.circle_filled(dot_center, 6.5, dot.gamma_multiply(halo_inner));
    painter.circle_filled(dot_center, 4.5, dot);
    let text_pos = egui::pos2(
        x0 + 2.0 * halo_r + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, text_color);

    if !show_reset {
        return false;
    }

    let btn_size = 32.0;
    let btn_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.right() - 8.0 - btn_size,
            rect.center().y - btn_size * 0.5,
        ),
        Vec2::splat(btn_size),
    );
    let resp = ui
        .interact(btn_rect, ui.id().with("status_pill_reset"), Sense::CLICK)
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Reset");
    let btn_fill = if resp.hovered() { GRAY_150 } else { WHITE };
    let icon_color = if resp.hovered() { NAVY } else { text_color };
    ui.painter().rect(
        btn_rect,
        6.0,
        btn_fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    paint_reload_icon(ui.painter(), btn_rect.center(), 6.5, icon_color);
    resp.clicked()
}

/// Amber "No thermal printer configured" notice. Returns `true` if "Open Settings" clicked.
fn printer_notice(ui: &mut Ui) -> bool {
    let mut clicked = false;
    boxed(
        ui,
        NOTE_BG,
        Stroke::new(1.0_f32, YELLOW),
        8,
        Margin::symmetric(12, 8),
        |ui| {
            let (row, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
            let font = font_semibold(12.5);
            let btn_w = text_button_width(ui, "Open Settings", font.clone(), 12.0);
            let btn_rect = egui::Rect::from_min_size(
                egui::pos2(row.right() - btn_w, row.top()),
                egui::vec2(btn_w, row.height()),
            );
            ui.painter().text(
                egui::pos2(row.left(), row.center().y),
                Align2::LEFT_CENTER,
                "No thermal printer configured",
                font_semibold(13.0),
                NOTE_TEXT,
            );
            let style = ButtonStyle::solid(WHITE, Color32::from_rgb(0xff, 0xe8, 0xa1), NOTE_TEXT)
                .with_stroke(YELLOW);
            clicked = overlay_button(
                ui,
                btn_rect,
                ui.id().with("printer_notice_settings"),
                "Open Settings",
                font,
                style,
            )
            .clicked();
        },
    );
    clicked
}

/// Shared Happy Return / Customer Packed prompt card. Returns `Some(yes)` when answered.
fn prompt_box(ui: &mut Ui, question: &str) -> Option<bool> {
    let mut answer = None;
    boxed(
        ui,
        GRAY_100,
        Stroke::new(2.0_f32, NAVY),
        8,
        Margin::same(16),
        |ui| {
            wrapped(ui, question, font_bold(14.0), NAVY);
            ui.add_space(14.0);
            let gap = 12.0;
            let button_w = ((ui.available_width() - gap) * 0.5).floor();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let size = egui::vec2(button_w, 42.0);
                if flat_button(
                    ui,
                    size,
                    "No",
                    font_bold(14.0),
                    ButtonStyle::solid(RED, RED_HOVER, WHITE),
                )
                .clicked()
                {
                    answer = Some(false);
                }
                if flat_button(
                    ui,
                    size,
                    "Yes",
                    font_bold(14.0),
                    ButtonStyle::solid(GREEN, GREEN_HOVER, WHITE),
                )
                .clicked()
                {
                    answer = Some(true);
                }
            });
        },
    );
    answer
}

fn alert_badge(ui: &mut Ui, badge: &AlertBadge) {
    match badge {
        AlertBadge::Green { text } => {
            boxed(
                ui,
                GREEN,
                Stroke::NONE,
                18,
                Margin::symmetric(20, 10),
                |ui| {
                    wrapped(ui, text, font_bold(14.0), WHITE);
                },
            );
        }
        AlertBadge::Yellow { text } => {
            boxed(
                ui,
                YELLOW,
                Stroke::NONE,
                12,
                Margin::symmetric(16, 10),
                |ui| {
                    wrapped(ui, text, font_bold(13.5), TEXT_DARK);
                },
            );
        }
        AlertBadge::Danger { text } => {
            boxed(
                ui,
                DANGER_BG,
                Stroke::new(1.0_f32, DANGER_BORDER),
                12,
                Margin::symmetric(16, 10),
                |ui| {
                    wrapped(ui, text, font_bold(13.5), DANGER_TEXT);
                },
            );
        }
    }
}

fn counter_instructions(ui: &mut Ui, ctx: &egui::Context) {
    ui.add_space(26.0);
    let (rule, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    let ppp = ctx.pixels_per_point();
    let y = snap_to_pixel(rule.top(), ppp) + 0.5 / ppp;
    paint_dashed_rule(ui.painter(), rule.left(), rule.right(), y, GRAY_400);
    ui.add_space(14.0);

    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        let title = LayoutJob::single_section(
            "COUNTER INSTRUCTIONS".to_owned(),
            text_format(font_bold(10.0), MUTED, 1.0),
        );
        ui.add(Label::new(title).selectable(false));
        ui.add_space(6.0);
        for line in COUNTER_INSTRUCTIONS {
            ui.add(label(line, font_regular(12.0), TEXT_BODY).wrap());
            ui.add_space(3.0);
        }
    });
}

fn installed_banner(ui: &mut Ui, actions: &mut Vec<BannerAction>) {
    let bg = Color32::from_rgb(0xe8, 0xf6, 0xec);
    let border = Color32::from_rgb(0xa3, 0xd9, 0xb1);
    let text_color = Color32::from_rgb(0x15, 0x57, 0x24);

    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row_h = 28.0;
            ui.horizontal(|ui| {
                ui.set_min_height(row_h);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if close_icon_button(ui, 22.0, text_color, border)
                        .on_hover_text("Dismiss")
                        .clicked()
                    {
                        actions.push(BannerAction::DismissInstalled);
                    }
                    let btn_font = font_bold(12.0);
                    let btn_w =
                        text_button_width(ui, "Add Desktop Shortcut", btn_font.clone(), 12.0);
                    if flat_button(
                        ui,
                        egui::vec2(btn_w, 26.0),
                        "Add Desktop Shortcut",
                        btn_font,
                        ButtonStyle::solid(GREEN, GREEN_HOVER, WHITE),
                    )
                    .clicked()
                    {
                        actions.push(BannerAction::AddDesktopShortcut);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            label(
                                "Installed to Start Menu — launch anytime from Start.",
                                font_semibold(12.5),
                                text_color,
                            )
                            .truncate(),
                        );
                    });
                });
            });
        });
}

fn banner_text(ui: &mut Ui, text: &str) -> egui::Response {
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add(label(text, font_semibold(13.0), UPDATE_TEXT).truncate())
    })
    .inner
}

fn banner_button(ui: &mut Ui, label: &str) -> egui::Response {
    let font = font_bold(12.5);
    let width = text_button_width(ui, label, font.clone(), 12.0);
    flat_button(
        ui,
        egui::vec2(width, 28.0),
        label,
        font,
        ButtonStyle::solid(NAVY, NAVY_HOVER, WHITE),
    )
}

/// Dismissible red toast (`#f8d7da` / `#f5c6cb` / `#721c24`).
fn error_toast(
    ui: &mut Ui,
    title: &str,
    message: &str,
    offer_settings: bool,
    actions: &mut Vec<BannerAction>,
    dismiss: BannerAction,
) {
    Frame::new()
        .fill(DANGER_BG)
        .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.add(label(title, font_bold(13.5), DANGER_TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if close_icon_button(ui, 22.0, DANGER_TEXT, DANGER_BORDER)
                        .on_hover_text("Dismiss")
                        .clicked()
                    {
                        actions.push(dismiss);
                    }
                    if offer_settings {
                        let font = font_semibold(12.0);
                        let width = text_button_width(ui, "Open Settings", font.clone(), 10.0);
                        let style = ButtonStyle::solid(WHITE, GRAY_100, DANGER_TEXT)
                            .with_stroke(DANGER_BORDER);
                        if flat_button(ui, egui::vec2(width, 24.0), "Open Settings", font, style)
                            .clicked()
                        {
                            actions.push(BannerAction::OpenSettings);
                        }
                    }
                });
            });
            ui.add(label(message, font_regular(12.5), DANGER_TEXT).wrap());
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_instructions_match_spec_text() {
        assert!(COUNTER_INSTRUCTIONS[0].contains("F3"));
        assert!(COUNTER_INSTRUCTIONS[1].contains("configured printer \u{2014} place on item"));
        assert!(COUNTER_INSTRUCTIONS[2].contains("PostalMate"));
    }

    #[test]
    fn prompt_texts_match_spec() {
        assert!(HAPPY_RETURN_QUESTION.starts_with("This appears to be a Happy Return"));
        assert!(CUSTOMER_PACKED_QUESTION.starts_with("This item is marked as customer packed"));
        assert_eq!(
            HAPPY_RETURN_NOTE,
            "Please try this return in PostalMate first."
        );
    }

    #[test]
    fn status_pill_label_reflects_generating_state() {
        assert_eq!(status_pill_label(false), "Ready to Scan");
        assert_eq!(status_pill_label(true), "Generating Code");
    }

    #[test]
    fn whats_new_auto_opens_only_after_update_or_version_bump_on_existing_install() {
        // Fresh install without --just-updated should not nag.
        assert!(!should_auto_open_whats_new(false, false, None, "2.0.2"));
        // Explicit --just-updated always opens.
        assert!(should_auto_open_whats_new(true, false, None, "2.0.2"));
        assert!(should_auto_open_whats_new(
            true,
            true,
            Some("2.0.2"),
            "2.0.2"
        ));
        // Existing install upgraded from previous/untracked version opens once.
        assert!(should_auto_open_whats_new(false, true, None, "2.0.2"));
        assert!(should_auto_open_whats_new(
            false,
            true,
            Some("2.0.1"),
            "2.0.2"
        ));
        // Normal subsequent launch on same version does not reopen.
        assert!(!should_auto_open_whats_new(
            false,
            true,
            Some("2.0.2"),
            "2.0.2"
        ));
    }

    #[test]
    fn footer_label_uses_postal_pro_branding() {
        assert_eq!(
            footer_label("0.1.0", None),
            "Postal Pro v0.1.0  \u{2022}  No Printer Configured"
        );
        assert_eq!(
            footer_label("0.1.0", Some("Zebra ZD421")),
            "Postal Pro v0.1.0  \u{2022}  Printer: Zebra ZD421"
        );
    }

    #[test]
    fn normalize_manual_input_strips_newlines_and_rejects_blank() {
        assert_eq!(normalize_manual_input(""), None);
        assert_eq!(normalize_manual_input("   \r\n\t  "), None);
        assert_eq!(
            normalize_manual_input("UNPK-1Z123456789_1031\r\n"),
            Some("UNPK-1Z123456789_1031".to_string())
        );
        assert_eq!(
            normalize_manual_input("  AMZN|123 456  "),
            Some("  AMZN|123 456  ".to_string())
        );
    }
}
