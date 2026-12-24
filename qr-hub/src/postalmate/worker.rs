//! Dedicated Win32 message-pump thread for PostalMate hooks, `SetWinEventHook` dialog
//! watcher, Drop-Off HUD bar, `"Amazon/UPS QR Codes"` alias button, `"Postal Pro Settings"`
//! button, green in-PostalMate `"Update Available"` banner across all PostalMate screens,
//! PMTools PIMMS `"Check All"` button, Windows system tray icon, and resilient PostalMate
//! restart/hook recovery.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_D, VK_DELETE, VK_ESCAPE, VK_F2, VK_F3,
    VK_F4, VK_L, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_Q, VK_R, VK_RCONTROL, VK_RETURN,
    VK_RMENU, VK_RSHIFT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, KillTimer, PostMessageW, PostQuitMessage, SetTimer,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, EVENT_OBJECT_SHOW,
    EVENT_SYSTEM_DIALOGSTART, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_TIMER,
};

use crate::config::PostalMateConfig;
use crate::postalmate::bridge::{
    bring_window_to_front, execute_inject_tracking, find_window_by_title, get_window_rect,
    hide_window, hwnd, is_grid_popup_open, show_window_and_focus, translate_vk_to_string,
    DropOffControls, PostalMateBridge, SYNTHETIC_TAG,
};
use crate::postalmate::hud::{HudAction, HudState, HudWindow};
use crate::postalmate::pmtools::{
    execute_check_all_packages, CheckAllProgress, PmToolsBridge, PmToolsControls,
};
use crate::postalmate::pmtools_btn::{
    hide_pmtools_check_all_btn, update_pmtools_check_all_btn, CheckAllVisual,
    PmToolsCheckAllWindow, PMTOOLS_BTN_HEIGHT, PMTOOLS_BTN_WIDTH,
};
use crate::postalmate::qr_alias_btn::{
    bounds_above_qr_button, hide_qr_alias_btn, update_qr_alias_btn, QrAliasButtonWindow,
};
use crate::postalmate::settings_btn::{
    hide_settings_btn, update_settings_btn, SettingsButtonWindow, SETTINGS_BTN_HEIGHT,
    SETTINGS_BTN_WIDTH,
};
use crate::postalmate::tray::{TrayAction, TrayIcon, TrayMenuState};
use crate::postalmate::update_banner::{
    hide_update_banner, update_update_banner, UpdateBannerWindow, UPDATE_BANNER_HEIGHT,
    UPDATE_BANNER_WIDTH,
};
use crate::postalmate::{
    is_streaming_qr_prefix, PostalMateCommand, PostalMateEvent, PostalMateStatus,
    UpdateBannerVisual,
};

const POLL_TIMER_ID: usize = 0x5050_524F; // "PPRO"
const APP_WINDOW_TITLE: &str = "Postal Pro";
const AUTO_UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);

fn log_path() -> Option<std::path::PathBuf> {
    crate::config::config_dir().map(|dir| dir.join("postalpro.log"))
}

fn log_pm(msg: &str) {
    if let Some(path) = log_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }
}

struct WorkerState {
    config: PostalMateConfig,
    bridge: PostalMateBridge,
    pmtools: PmToolsBridge,
    hud: Option<HudWindow>,
    qr_alias_btn: Option<QrAliasButtonWindow>,
    settings_btn: Option<SettingsButtonWindow>,
    update_banner: Option<UpdateBannerWindow>,
    update_banner_visual: UpdateBannerVisual,
    last_notified_update_version: Option<String>,
    last_auto_update_check: Instant,
    pmtools_btn: Option<PmToolsCheckAllWindow>,
    tray: Option<TrayIcon>,
    app_hwnd: isize,
    main_window_should_be_visible: bool,
    qr_hub_open: bool,
    qr_hub_grace_until: Option<Instant>,
    last_qr_hub_inject_at: Option<Instant>,
    inject_in_progress: Arc<AtomicBool>,
    pmtools_check_all_busy: Arc<AtomicBool>,
    pmtools_check_all_progress: Arc<CheckAllProgress>,
    pmtools_feedback: Arc<Mutex<Option<(CheckAllVisual, Instant)>>>,
    evt_tx: Sender<PostalMateEvent>,
    wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
    last_status: PostalMateStatus,
    last_pm_pid: u32,
    last_pmtools_pid: u32,
    hud_message: Option<(String, Instant)>,
    /// Live shadow buffer of characters typed into `TrackingEdit` so we can detect an
    /// unambiguous return QR prefix (`AFNLF`, `UNPK-`, `HR|`) within 3-5 chars and swallow
    /// the rest of the stream before PostalMate's 70-char TEdit limit triggers an error.
    qr_shadow_buf: String,
    qr_shadow_last_key: Option<Instant>,
    capturing_qr_stream: bool,
    kb_hook: HHOOK,
    dlg_hook: HWINEVENTHOOK,
    show_hook: HWINEVENTHOOK,
}

impl WorkerState {
    fn emit(&self, evt: PostalMateEvent) {
        let _ = self.evt_tx.send(evt);
        if let Some(wake) = &self.wake_ui {
            wake();
        }
    }

    fn set_hud_msg(&mut self, msg: impl Into<String>) {
        self.hud_message = Some((msg.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn resolve_app_hwnd(&mut self) -> HWND {
        if self.app_hwnd != 0 && unsafe { IsWindow(hwnd(self.app_hwnd)).as_bool() } {
            return hwnd(self.app_hwnd);
        }
        self.app_hwnd = 0;
        if let Some(found) = find_window_by_title(APP_WINDOW_TITLE) {
            self.app_hwnd = found.0 as isize;
            return found;
        }
        HWND(std::ptr::null_mut())
    }

    fn summon_main_window(&mut self, event: PostalMateEvent, hud_msg: Option<&str>) {
        self.main_window_should_be_visible = true;
        let is_qr_hub = matches!(event, PostalMateEvent::SummonQrHub);
        self.qr_hub_open = is_qr_hub;
        if is_qr_hub {
            self.qr_hub_grace_until = Some(Instant::now() + Duration::from_millis(450));
        }
        // Emit the event BEFORE ShowWindow wakes the UI thread so the UI never processes
        // a stale HideWindow ahead of the new Summon event.
        self.emit(event);
        let app = self.resolve_app_hwnd();
        if !app.0.is_null() {
            show_window_and_focus(app);
        }
        if let Some(m) = hud_msg {
            self.set_hud_msg(m);
        }
    }

    fn hide_main_window(&mut self) {
        self.main_window_should_be_visible = false;
        self.qr_hub_open = false;
        self.qr_hub_grace_until = None;
        self.last_qr_hub_inject_at = None;
        let app = self.resolve_app_hwnd();
        if !app.0.is_null() {
            hide_window(app);
        }
    }

    /// Returns the QR Hub window HWND to restore to the foreground after dismissing a
    /// UPS Drop-Off warning if QR Hub is currently open (or just injected a QR code).
    fn qr_hub_restore_hwnd(&mut self) -> HWND {
        let active_qr_hub = self.qr_hub_open
            || self
                .last_qr_hub_inject_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        if active_qr_hub {
            self.resolve_app_hwnd()
        } else {
            HWND(std::ptr::null_mut())
        }
    }

    fn reset_qr_shadow(&mut self) {
        self.qr_shadow_buf.clear();
        self.qr_shadow_last_key = None;
        self.capturing_qr_stream = false;
    }

    fn is_app_foreground(&mut self) -> bool {
        let app = self.resolve_app_hwnd();
        if app.0.is_null() || unsafe { !IsWindowVisible(app).as_bool() } {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() };
        fg == app
    }

    fn return_to_postalmate(&mut self) -> bool {
        let c = self.bridge.refresh();
        if c.is_dropoff_open() {
            if c.tracking_edit != 0 {
                let _ = self.bridge.focus_tracking_input();
            } else {
                bring_window_to_front(hwnd(c.dropoff_window));
            }
            self.set_hud_msg("Returned to PostalMate (F3)");
            return true;
        }
        if c.active_ship_window != 0 && c.is_shipping_screen_open() {
            bring_window_to_front(hwnd(c.active_ship_window));
            return true;
        }
        if c.main_ship_window != 0 && c.is_main_ship_visible {
            bring_window_to_front(hwnd(c.main_ship_window));
            return true;
        }
        false
    }

    fn hud_hwnd(&self) -> HWND {
        self.hud
            .as_ref()
            .map(HudWindow::hwnd)
            .unwrap_or(HWND(std::ptr::null_mut()))
    }

    fn qr_alias_btn_hwnd(&self) -> HWND {
        self.qr_alias_btn
            .as_ref()
            .map(QrAliasButtonWindow::hwnd)
            .unwrap_or(HWND(std::ptr::null_mut()))
    }

    fn settings_btn_hwnd(&self) -> HWND {
        self.settings_btn
            .as_ref()
            .map(SettingsButtonWindow::hwnd)
            .unwrap_or(HWND(std::ptr::null_mut()))
    }

    fn update_banner_hwnd(&self) -> HWND {
        self.update_banner
            .as_ref()
            .map(UpdateBannerWindow::hwnd)
            .unwrap_or(HWND(std::ptr::null_mut()))
    }

    fn pmtools_btn_hwnd(&self) -> HWND {
        self.pmtools_btn
            .as_ref()
            .map(PmToolsCheckAllWindow::hwnd)
            .unwrap_or(HWND(std::ptr::null_mut()))
    }

    fn teardown_overlays_and_tray(&mut self) {
        self.tray = None;
        self.hud = None;
        self.qr_alias_btn = None;
        self.settings_btn = None;
        self.update_banner = None;
        self.pmtools_btn = None;
    }

    fn reinstall_hooks(&mut self, reason: &str) {
        unsafe {
            if !self.kb_hook.0.is_null() {
                let _ = UnhookWindowsHookEx(self.kb_hook);
                self.kb_hook = HHOOK::default();
            }
            if !self.dlg_hook.0.is_null() {
                let _ = UnhookWinEvent(self.dlg_hook);
                self.dlg_hook = HWINEVENTHOOK::default();
            }
            if !self.show_hook.0.is_null() {
                let _ = UnhookWinEvent(self.show_hook);
                self.show_hook = HWINEVENTHOOK::default();
            }

            let hmod = GetModuleHandleW(None).unwrap_or_default();
            self.kb_hook =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hmod, 0).unwrap_or_default();
            self.dlg_hook = SetWinEventHook(
                EVENT_SYSTEM_DIALOGSTART,
                EVENT_SYSTEM_DIALOGSTART,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            self.show_hook = SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
        }
        log_pm(&format!(
            "hooks reinstalled ({reason}): kb=0x{:X} dlg=0x{:X} show=0x{:X}",
            self.kb_hook.0 as usize, self.dlg_hook.0 as usize, self.show_hook.0 as usize
        ));
    }
}

thread_local! {
    static WORKER: RefCell<Option<WorkerState>> = const { RefCell::new(None) };
}

pub fn run(
    initial_config: PostalMateConfig,
    cmd_rx: Receiver<PostalMateCommand>,
    evt_tx: Sender<PostalMateEvent>,
    wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let hud = HudWindow::create();
    let qr_alias_btn = QrAliasButtonWindow::create();
    let settings_btn = SettingsButtonWindow::create();
    let update_banner = UpdateBannerWindow::create();
    let pmtools_btn = PmToolsCheckAllWindow::create();
    let tray = TrayIcon::create();
    let hmod = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let kb_hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hmod, 0).unwrap_or_default()
    };
    let dlg_hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_DIALOGSTART,
            EVENT_SYSTEM_DIALOGSTART,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let show_hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    let state = WorkerState {
        config: initial_config,
        bridge: PostalMateBridge::new(),
        pmtools: PmToolsBridge::new(),
        hud,
        qr_alias_btn,
        settings_btn,
        update_banner,
        update_banner_visual: UpdateBannerVisual::Hidden,
        last_notified_update_version: None,
        last_auto_update_check: Instant::now(),
        pmtools_btn,
        tray,
        app_hwnd: 0,
        main_window_should_be_visible: false,
        qr_hub_open: false,
        qr_hub_grace_until: None,
        last_qr_hub_inject_at: None,
        inject_in_progress: Arc::new(AtomicBool::new(false)),
        pmtools_check_all_busy: Arc::new(AtomicBool::new(false)),
        pmtools_check_all_progress: Arc::new(CheckAllProgress::default()),
        pmtools_feedback: Arc::new(Mutex::new(None)),
        evt_tx,
        wake_ui,
        last_status: PostalMateStatus::default(),
        last_pm_pid: 0,
        last_pmtools_pid: 0,
        hud_message: None,
        qr_shadow_buf: String::new(),
        qr_shadow_last_key: None,
        capturing_qr_stream: false,
        kb_hook,
        dlg_hook,
        show_hook,
    };

    WORKER.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    let timer = unsafe { SetTimer(HWND(std::ptr::null_mut()), POLL_TIMER_ID, 75, None) };
    log_pm(&format!(
        "worker started: timer={timer} kb=0x{:X} dlg=0x{:X} show=0x{:X}",
        kb_hook.0 as usize, dlg_hook.0 as usize, show_hook.0 as usize
    ));

    // Immediate initial tick so PostalMate PID & Drop-Off controls are discovered at t=0.
    let _ = process_tick(&cmd_rx);

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0).as_bool() } {
        // When hWnd is NULL, Win32 SetTimer ignores nIDEvent and returns its own timer ID.
        if msg.message == WM_TIMER && msg.wParam.0 == timer {
            let should_quit = process_tick(&cmd_rx);
            if should_quit {
                unsafe { PostQuitMessage(0) };
                break;
            }
        } else {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    if timer != 0 {
        unsafe {
            let _ = KillTimer(HWND(std::ptr::null_mut()), timer);
        }
    }

    WORKER.with(|cell| {
        if let Some(mut st) = cell.borrow_mut().take() {
            st.teardown_overlays_and_tray();
            unsafe {
                if !st.kb_hook.0.is_null() {
                    let _ = UnhookWindowsHookEx(st.kb_hook);
                }
                if !st.dlg_hook.0.is_null() {
                    let _ = UnhookWinEvent(st.dlg_hook);
                }
                if !st.show_hook.0.is_null() {
                    let _ = UnhookWinEvent(st.show_hook);
                }
            }
        }
    });
}

fn process_tick(cmd_rx: &Receiver<PostalMateCommand>) -> bool {
    enum HudOp {
        None,
        Hide,
        Update(i32, i32, i32, i32, HudState),
    }
    enum QrAliasBtnOp {
        None,
        Hide,
        Update(i32, i32, i32, i32),
    }
    enum SettingsBtnOp {
        None,
        Hide,
        Update(i32, i32, i32, i32),
    }
    enum UpdateBannerOp {
        None,
        Hide,
        Update(i32, i32, i32, i32, UpdateBannerVisual),
    }
    enum PmToolsBtnOp {
        None,
        Hide,
        Update(i32, i32, i32, i32, CheckAllVisual),
    }

    let mut should_quit = false;
    let mut hud_op = HudOp::None;
    let mut qr_alias_btn_op = QrAliasBtnOp::None;
    let mut settings_btn_op = SettingsBtnOp::None;
    let mut update_banner_op = UpdateBannerOp::None;
    let mut pmtools_btn_op = PmToolsBtnOp::None;

    WORKER.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = borrow.as_mut() else {
            return;
        };

        // 1. Drain commands from Postal Pro UI
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                PostalMateCommand::UpdateConfig(cfg) => {
                    st.config = cfg;
                }
                PostalMateCommand::RegisterMainWindow(raw) => {
                    st.app_hwnd = raw;
                }
                PostalMateCommand::InjectTracking {
                    text,
                    set_carrier_ups,
                    stay_in_qr_hub,
                } => {
                    if !st.config.enabled || !st.config.auto_inject_dropoff {
                        continue;
                    }
                    if stay_in_qr_hub {
                        st.qr_hub_open = true;
                        st.last_qr_hub_inject_at = Some(Instant::now());
                        // Grace period covers async UPS dropdown + Confirm + immediate OnlineError.
                        st.qr_hub_grace_until = Some(Instant::now() + Duration::from_millis(3500));
                    }
                    let app_hwnd_raw = st.resolve_app_hwnd().0 as isize;
                    let cfg_clone = st.config.clone();
                    match st.bridge.prepare_dropoff_for_inject() {
                        Ok(controls) => {
                            let busy = Arc::clone(&st.inject_in_progress);
                            busy.store(true, Ordering::SeqCst);
                            let evt_tx = st.evt_tx.clone();
                            let wake_ui = st.wake_ui.clone();
                            st.set_hud_msg(if set_carrier_ups && cfg_clone.auto_set_ups_carrier {
                                format!("Injecting {text} -> UPS...")
                            } else {
                                format!("Injecting {text}...")
                            });
                            thread::spawn(move || {
                                let res = execute_inject_tracking(
                                    controls,
                                    &text,
                                    set_carrier_ups,
                                    stay_in_qr_hub,
                                    app_hwnd_raw,
                                    &cfg_clone,
                                );
                                match res {
                                    Ok(msg) => {
                                        log_pm(&format!(
                                            "inject_tracking: ok set_carrier_ups={set_carrier_ups} stay_in_qr_hub={stay_in_qr_hub}"
                                        ));
                                        let _ = evt_tx.send(PostalMateEvent::InjectionResult {
                                            text,
                                            injected: true,
                                            message: msg,
                                        });
                                    }
                                    Err(err) => {
                                        log_pm(&format!("inject_tracking: err={err}"));
                                        let _ = evt_tx.send(PostalMateEvent::InjectionResult {
                                            text,
                                            injected: false,
                                            message: err,
                                        });
                                    }
                                }
                                if let Some(wake) = &wake_ui {
                                    wake();
                                }
                                // Brief settle after show_window_and_focus before clearing busy flag.
                                thread::sleep(Duration::from_millis(120));
                                busy.store(false, Ordering::SeqCst);
                            });
                        }
                        Err(err) => {
                            log_pm(&format!("inject_tracking: err={err}"));
                            st.emit(PostalMateEvent::InjectionResult {
                                text,
                                injected: false,
                                message: err,
                            });
                        }
                    }
                }
                PostalMateCommand::DismissQrHubToDropOff => {
                    st.hide_main_window();
                    let _ = st.return_to_postalmate();
                }
                PostalMateCommand::HideMainWindow => {
                    st.hide_main_window();
                }
                PostalMateCommand::ShowMainWindow => {
                    st.main_window_should_be_visible = true;
                    st.qr_hub_open = true;
                    st.qr_hub_grace_until = Some(Instant::now() + Duration::from_millis(500));
                    let app = st.resolve_app_hwnd();
                    if !app.0.is_null() {
                        show_window_and_focus(app);
                    }
                }
                PostalMateCommand::NotifyUpdateAvailable { version } => {
                    if !st.update_banner_visual.is_visible() {
                        st.update_banner_visual = UpdateBannerVisual::Available {
                            version: version.clone(),
                        };
                    }
                    if st.last_notified_update_version.as_deref() != Some(version.as_str()) {
                        st.last_notified_update_version = Some(version.clone());
                        if let Some(tray) = &st.tray {
                            tray.show_balloon(
                                "Postal Pro Update Available",
                                &format!(
                                    "Version v{version} is ready. Click the green update banner in PostalMate to update."
                                ),
                            );
                        }
                    }
                }
                PostalMateCommand::NotifyUpdated { version } => {
                    if let Some(tray) = &st.tray {
                        tray.show_balloon(
                            "Postal Pro Updated",
                            &format!(
                                "Now running v{version} in the background. Click the tray icon for Settings."
                            ),
                        );
                    }
                }
                PostalMateCommand::SetUpdateBanner(visual) => {
                    st.update_banner_visual = visual;
                }
                PostalMateCommand::Shutdown => {
                    st.teardown_overlays_and_tray();
                    should_quit = true;
                    return;
                }
            }
        }

        // 1b. Enforce hidden-in-tray state if eframe/winit tries to unhide the window after
        //     its initial GL frame when neither Settings nor QR Hub has been summoned.
        if !st.main_window_should_be_visible {
            let app = st.resolve_app_hwnd();
            if !app.0.is_null() && unsafe { IsWindowVisible(app).as_bool() } {
                hide_window(app);
            }
        }

        // 1c. Periodic quiet background update check (runs even while hidden in system tray).
        if st.last_auto_update_check.elapsed() >= AUTO_UPDATE_CHECK_INTERVAL {
            st.last_auto_update_check = Instant::now();
            if !st.update_banner_visual.is_visible() {
                st.emit(PostalMateEvent::BackgroundUpdateCheck);
            }
        }

        // 2. Process any system tray icon clicks / context menu commands
        let tray_actions = st
            .tray
            .as_ref()
            .map(TrayIcon::take_actions)
            .unwrap_or_default();
        for action in tray_actions {
            match action {
                TrayAction::OpenSettings => {
                    st.summon_main_window(PostalMateEvent::OpenSettings, None);
                }
                TrayAction::CheckUpdates => {
                    st.summon_main_window(PostalMateEvent::CheckForUpdates, None);
                }
                TrayAction::ToggleEnabled => {
                    st.config.enabled = !st.config.enabled;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::ToggleHud => {
                    st.config.show_dropoff_hud = !st.config.show_dropoff_hud;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::ToggleDropOffQrAlias => {
                    st.config.show_dropoff_qr_alias_button =
                        !st.config.show_dropoff_qr_alias_button;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::ToggleSkipEmail => {
                    st.config.auto_skip_email_receipt = !st.config.auto_skip_email_receipt;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::TogglePmToolsCheckAll => {
                    st.config.show_pmtools_check_all_button =
                        !st.config.show_pmtools_check_all_button;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::ResetOverlayPositions => {
                    st.config.hud_offset_x = 0;
                    st.config.hud_offset_y = 0;
                    st.config.qr_alias_offset_x = 0;
                    st.config.qr_alias_offset_y = 0;
                    st.config.pmtools_check_all_offset_x = 0;
                    st.config.pmtools_check_all_offset_y = 0;
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
                TrayAction::OpenLog => {
                    if let Some(path) = log_path() {
                        if let Some(dir) = path.parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        if !path.exists() {
                            let _ = std::fs::write(&path, "");
                        }
                        let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
                    }
                }
                TrayAction::Exit => {
                    st.emit(PostalMateEvent::ExitRequested);
                    let app = st.resolve_app_hwnd();
                    st.teardown_overlays_and_tray();
                    if !app.0.is_null() {
                        unsafe {
                            let _ = PostMessageW(app, WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                    // Fallback exit in case winit/eframe is asleep while hidden in the tray.
                    thread::spawn(|| {
                        thread::sleep(Duration::from_millis(350));
                        std::process::exit(0);
                    });
                    should_quit = true;
                    return;
                }
            }
        }

        if !st.config.enabled {
            hud_op = HudOp::Hide;
            qr_alias_btn_op = QrAliasBtnOp::Hide;
            settings_btn_op = SettingsBtnOp::Hide;
            update_banner_op = UpdateBannerOp::Hide;
            pmtools_btn_op = PmToolsBtnOp::Hide;
            if let Some(tray) = &st.tray {
                tray.update_state(
                    TrayMenuState {
                        status_line: "Postal Pro \u{2014} Integration Paused".to_string(),
                        enabled: false,
                        show_dropoff_hud: st.config.show_dropoff_hud,
                        show_dropoff_qr_alias: st.config.show_dropoff_qr_alias_button,
                        auto_skip_email: st.config.auto_skip_email_receipt,
                        show_pmtools_check_all: st.config.show_pmtools_check_all_button,
                    },
                    "Postal Pro \u{2014} Paused (click to open)",
                );
            }
            return;
        }

        // 3. Refresh live PostalMate & PMTools windows and controls (timeout-safe, multi-PID aware)
        let c = st.bridge.refresh();
        let pmtools = st.pmtools.refresh();

        if pmtools.process_id != st.last_pmtools_pid {
            let prev = st.last_pmtools_pid;
            st.last_pmtools_pid = pmtools.process_id;
            if pmtools.process_id == 0 {
                log_pm(&format!("PMTools closed (prev pid={prev})"));
                st.pmtools.reset();
            } else {
                log_pm(&format!(
                    "PMTools detected (pid={} prev={prev})",
                    pmtools.process_id
                ));
            }
        }

        // Detect PostalMate close/reopen PID transitions and automatically heal hooks + state!
        if c.process_id != st.last_pm_pid {
            let prev = st.last_pm_pid;
            st.last_pm_pid = c.process_id;
            st.reset_qr_shadow();
            if c.process_id == 0 {
                log_pm(&format!("PostalMate closed (prev pid={prev})"));
                st.bridge.reset_for_restart();
            } else {
                log_pm(&format!(
                    "PostalMate detected (pid={} prev={prev})",
                    c.process_id
                ));
                if prev != 0 {
                    st.reinstall_hooks("postalmate-restarted");
                } else {
                    st.reinstall_hooks("postalmate-opened");
                }
            }
        }

        // If keyboard hook failed to install initially, retry cleanly.
        if st.kb_hook.0.is_null() {
            st.reinstall_hooks("hook-missing");
        }

        // Auto-expire stale QR shadow/capture buffer after 1.5s of inactivity
        if let Some(last) = st.qr_shadow_last_key {
            if last.elapsed() > Duration::from_millis(1500) {
                st.reset_qr_shadow();
            }
        }

        // 4. Handle Receipt Options auto-skip, UPS Access Point error auto-dismiss & Ship-To filter
        if let Some(msg) = st.bridge.check_and_handle_receipt_options(&st.config) {
            st.set_hud_msg(msg);
        }
        let restore_hwnd = st.qr_hub_restore_hwnd();
        if let Some(msg) = st
            .bridge
            .check_and_handle_ups_ap_error(&st.config, restore_hwnd)
        {
            if st.qr_hub_open {
                st.qr_hub_grace_until = Some(Instant::now() + Duration::from_millis(1200));
            }
            log_pm(&msg);
        }
        if let Some(log_msg) = st.bridge.check_and_handle_ship_to_filter(&st.config) {
            log_pm(log_msg);
        }

        // 4b. Ephemeral QR Hub click-off auto-close: whenever QR Hub loses foreground focus,
        //     close it immediately so it never lingers over PostalMate (honoring grace periods
        //     & pending Drop-Off modals).
        if st.qr_hub_open && !st.inject_in_progress.load(Ordering::SeqCst) {
            let in_grace = st
                .qr_hub_grace_until
                .is_some_and(|until| Instant::now() < until);
            if !in_grace {
                let app = st.resolve_app_hwnd();
                let fg = unsafe { GetForegroundWindow() };
                let modal_pending = st.bridge.has_open_modal_over_dropoff();
                if !app.0.is_null() && fg != app && !modal_pending {
                    st.hide_main_window();
                    st.emit(PostalMateEvent::HideWindow);
                }
            }
        }

        // 5. Process any Drop-Off HUD button clicks or drag deltas
        let (hud_actions, drag_delta) = st
            .hud
            .as_ref()
            .map(HudWindow::take_events)
            .unwrap_or_default();

        if drag_delta.0 != 0 || drag_delta.1 != 0 {
            st.config.hud_offset_x += drag_delta.0;
            st.config.hud_offset_y += drag_delta.1;
            st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
        }

        for action in hud_actions {
            match action {
                HudAction::RecordEmail => {
                    if let Some(m) = st.bridge.trigger_record(true) {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::SummonQrHub => {
                    st.summon_main_window(
                        PostalMateEvent::SummonQrHub,
                        Some("Postal Pro opened (F3)"),
                    );
                }
                HudAction::PmQr => {
                    if let Some(m) = st.bridge.trigger_pm_qr() {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::ToggleReceipt => {
                    if let Some(m) = st.bridge.toggle_no_receipts() {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::Delete => {
                    if let Some(m) = st.bridge.trigger_delete() {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::FocusScan => {
                    if let Some(m) = st.bridge.focus_tracking_input() {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::CarrierMenu => {
                    if let Some(m) = st.bridge.trigger_carrier_dropdown(&st.config) {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::ToggleSkipEmail => {
                    st.config.auto_skip_email_receipt = !st.config.auto_skip_email_receipt;
                    let on = st.config.auto_skip_email_receipt;
                    st.set_hud_msg(if on {
                        "Auto-skip Receipt Options: ON"
                    } else {
                        "Auto-skip Receipt Options: OFF"
                    });
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
            }
        }

        // 5b. Process Drop-Off "Amazon/UPS QR Codes" alias button clicks / drags
        let (qr_alias_clicked, qr_alias_drag) = st
            .qr_alias_btn
            .as_ref()
            .map(QrAliasButtonWindow::take_events)
            .unwrap_or_default();
        if qr_alias_drag.0 != 0 || qr_alias_drag.1 != 0 {
            st.config.qr_alias_offset_x += qr_alias_drag.0;
            st.config.qr_alias_offset_y += qr_alias_drag.1;
            st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
        }
        if qr_alias_clicked {
            st.summon_main_window(
                PostalMateEvent::SummonQrHub,
                Some("QR Hub opened (Amazon/UPS QR Codes)"),
            );
        }

        // 6a. Process "Postal Pro Settings" button click on Other Activities tab
        if st
            .settings_btn
            .as_ref()
            .is_some_and(SettingsButtonWindow::take_clicked)
        {
            st.summon_main_window(PostalMateEvent::OpenPostalMateSettings, None);
        }

        // 6b. Process green "Update Available" banner click inside PostalMate
        if st
            .update_banner
            .as_ref()
            .is_some_and(UpdateBannerWindow::take_clicked)
            && st.update_banner_visual.is_clickable()
        {
            if let Some(version) = st.update_banner_visual.version().map(str::to_string) {
                log_pm(&format!("update_banner: clicked to install v{version}"));
                st.update_banner_visual = UpdateBannerVisual::Downloading { version, pct: None };
                st.emit(PostalMateEvent::InstallUpdateFromBanner);
            }
        }

        // 6c. Process PMTools PIMMS "Check All" button clicks / drags
        let (pmtools_clicked, pmtools_drag) = st
            .pmtools_btn
            .as_ref()
            .map(PmToolsCheckAllWindow::take_events)
            .unwrap_or_default();
        if pmtools_drag.0 != 0 || pmtools_drag.1 != 0 {
            st.config.pmtools_check_all_offset_x += pmtools_drag.0;
            st.config.pmtools_check_all_offset_y += pmtools_drag.1;
            st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
        }
        if pmtools_clicked
            && pmtools.grid != 0
            && !st.pmtools_check_all_busy.swap(true, Ordering::SeqCst)
        {
            if let Ok(mut fb) = st.pmtools_feedback.lock() {
                *fb = None;
            }
            let grid_hwnd_raw = pmtools.grid;
            let pmb_info = pmtools.pmb_label.clone().unwrap_or_default();
            let busy = Arc::clone(&st.pmtools_check_all_busy);
            let progress = Arc::clone(&st.pmtools_check_all_progress);
            let feedback = Arc::clone(&st.pmtools_feedback);
            progress.reset();
            thread::spawn(move || {
                let res = execute_check_all_packages(grid_hwnd_raw, Arc::clone(&progress));
                match res {
                    Ok(summary) => {
                        log_pm(&format!(
                            "pmtools check-all ({pmb_info}): total={} newly_checked={} already={} failed={} diag=[{}]",
                            summary.total,
                            summary.newly_checked,
                            summary.already_checked,
                            summary.failed,
                            summary.diag
                        ));
                        let visual = if summary.failed > 0 && summary.checked_total() == 0 {
                            CheckAllVisual::Error("Could not check".to_string())
                        } else {
                            CheckAllVisual::Done {
                                checked_total: summary.checked_total(),
                            }
                        };
                        if let Ok(mut fb) = feedback.lock() {
                            *fb = Some((visual, Instant::now() + Duration::from_millis(2500)));
                        }
                    }
                    Err(err) => {
                        log_pm(&format!("pmtools check-all error: {err}"));
                        if let Ok(mut fb) = feedback.lock() {
                            *fb = Some((
                                CheckAllVisual::Error("Check All Failed".to_string()),
                                Instant::now() + Duration::from_millis(2500),
                            ));
                        }
                    }
                }
                busy.store(false, Ordering::SeqCst);
            });
        }

        // 7. Emit connection status updates & update tray
        let cur_status = PostalMateStatus {
            postalmate_running: c.process_id != 0,
            dropoff_open: c.is_dropoff_open(),
            pmtools_running: pmtools.process_id != 0,
            pmtools_checkout_open: pmtools.is_checkout_open(),
            last_message: st.hud_message.as_ref().map(|(m, _)| m.clone()),
        };
        if cur_status.postalmate_running != st.last_status.postalmate_running
            || cur_status.dropoff_open != st.last_status.dropoff_open
            || cur_status.pmtools_running != st.last_status.pmtools_running
            || cur_status.pmtools_checkout_open != st.last_status.pmtools_checkout_open
        {
            log_pm(&format!(
                "status: pm_running={} dropoff_open={} pm_pid={} pmtools_running={} pmtools_checkout={} pmtools_pid={}",
                cur_status.postalmate_running,
                cur_status.dropoff_open,
                c.process_id,
                cur_status.pmtools_running,
                cur_status.pmtools_checkout_open,
                pmtools.process_id
            ));
            st.last_status = cur_status.clone();
            st.emit(PostalMateEvent::Status(cur_status.clone()));
        }

        if let Some(tray) = &st.tray {
            let (status_line, tip) = if let Some(ver) = st.update_banner_visual.version() {
                (
                    format!("Postal Pro \u{2014} Update v{ver} Available"),
                    "Postal Pro \u{2014} Update available (click green banner or Settings)",
                )
            } else if cur_status.dropoff_open {
                (
                    "Postal Pro \u{2014} Active on Drop-Off Screen".to_string(),
                    "Postal Pro \u{2014} Drop-Off Active (F3 for QR Hub)",
                )
            } else if cur_status.pmtools_checkout_open {
                (
                    "Postal Pro \u{2014} Active on PMTools Package Check Out".to_string(),
                    "Postal Pro \u{2014} PMTools PIMMS Check Out Active",
                )
            } else if cur_status.postalmate_running || cur_status.pmtools_running {
                (
                    "Postal Pro \u{2014} Connected".to_string(),
                    "Postal Pro \u{2014} Connected (click for Settings)",
                )
            } else {
                (
                    "Postal Pro \u{2014} Waiting for PostalMate / PMTools...".to_string(),
                    "Postal Pro \u{2014} Waiting for PostalMate / PMTools...",
                )
            };
            tray.update_state(
                TrayMenuState {
                    status_line,
                    enabled: st.config.enabled,
                    show_dropoff_hud: st.config.show_dropoff_hud,
                    show_dropoff_qr_alias: st.config.show_dropoff_qr_alias_button,
                    auto_skip_email: st.config.auto_skip_email_receipt,
                    show_pmtools_check_all: st.config.show_pmtools_check_all_button,
                },
                tip,
            );
        }

        // 8. Compute overlay placement (SetWindowPos/ShowWindow runs AFTER dropping WORKER borrow!)
        let overlay_hwnds = [
            st.hud_hwnd(),
            st.qr_alias_btn_hwnd(),
            st.settings_btn_hwnd(),
            st.update_banner_hwnd(),
        ];
        let pm_foreground = st.bridge.is_postalmate_foreground(&overlay_hwnds);

        let should_show_settings_btn = st.config.show_other_activities_settings_button
            && c.is_main_ship_visible
            && !c.is_dropoff_open()
            && c.main_other_activities_tab != 0
            && unsafe { !IsIconic(hwnd(c.main_ship_window)).as_bool() }
            && !st.bridge.has_open_modal_over_main_ship()
            && pm_foreground;

        if st.settings_btn.is_some() {
            if !should_show_settings_btn {
                settings_btn_op = SettingsBtnOp::Hide;
            } else if let Some((sx, sy, sw, sh)) = compute_other_activities_settings_bounds(&c) {
                settings_btn_op = SettingsBtnOp::Update(sx, sy, sw, sh);
            }
        }

        // Green Update Available banner: appears on ALL PostalMate screens (Home Screen
        // across every tab directly beside Settings / below shipping buttons, Drop-Off, and
        // every shipping screen) whenever an update is available and no modal blocks it.
        if st.update_banner.is_some() {
            let active_screen_clear = if c.is_dropoff_open() {
                !st.bridge.has_open_modal_over_dropoff()
                    && unsafe { !IsIconic(hwnd(c.dropoff_window)).as_bool() }
            } else if c.is_main_ship_visible {
                !st.bridge.has_open_modal_over_main_ship()
                    && unsafe { !IsIconic(hwnd(c.main_ship_window)).as_bool() }
            } else if c.is_shipping_screen_open() {
                !st.bridge.has_open_modal_over_shipping_screen()
                    && unsafe { !IsIconic(hwnd(c.active_ship_window)).as_bool() }
            } else {
                false
            };

            if !st.update_banner_visual.is_visible() || !pm_foreground || !active_screen_clear {
                update_banner_op = UpdateBannerOp::Hide;
            } else if let Some((ux, uy, uw, uh)) = compute_update_banner_bounds(&c) {
                update_banner_op =
                    UpdateBannerOp::Update(ux, uy, uw, uh, st.update_banner_visual.clone());
            } else {
                update_banner_op = UpdateBannerOp::Hide;
            }
        }

        let should_show_qr_alias = st.config.show_dropoff_qr_alias_button
            && c.is_dropoff_open()
            && c.qr_button != 0
            && unsafe {
                !IsIconic(hwnd(c.dropoff_window)).as_bool()
                    && IsWindowVisible(hwnd(c.qr_button)).as_bool()
            }
            && !st.bridge.has_open_modal_over_dropoff()
            && pm_foreground;

        if st.qr_alias_btn.is_some() {
            if !should_show_qr_alias {
                qr_alias_btn_op = QrAliasBtnOp::Hide;
            } else if let Some((ax, ay, aw, ah)) = compute_qr_alias_bounds(&c, &st.config) {
                qr_alias_btn_op = QrAliasBtnOp::Update(ax, ay, aw, ah);
            } else {
                qr_alias_btn_op = QrAliasBtnOp::Hide;
            }
        }

        let should_show_hud = st.config.show_dropoff_hud
            && c.is_dropoff_open()
            && unsafe { !IsIconic(hwnd(c.dropoff_window)).as_bool() }
            && !st.bridge.has_open_modal_over_dropoff()
            && pm_foreground;

        if st.hud.is_some() {
            if !should_show_hud {
                hud_op = HudOp::Hide;
            } else if let Some(drop_rect) = get_window_rect(hwnd(c.dropoff_window)) {
                let (x, y, w, h) = compute_hud_bounds(&c, drop_rect, &st.config);
                let rec_enabled = c.is_record_enabled();
                let (status_text, status_highlight) = match &st.hud_message {
                    Some((m, until)) if Instant::now() < *until => (m.clone(), true),
                    _ => (
                        if rec_enabled {
                            "Ready \u{2022} Ctrl+Enter to record".to_string()
                        } else {
                            "Ready \u{2022} Scan or F3 for QR Hub".to_string()
                        },
                        false,
                    ),
                };

                hud_op = HudOp::Update(
                    x,
                    y,
                    w,
                    h,
                    HudState {
                        record_enabled: rec_enabled,
                        delete_enabled: c.is_delete_enabled(),
                        no_receipts: c.is_no_receipts_checked(),
                        skip_email: st.config.auto_skip_email_receipt,
                        status_text,
                        status_highlight,
                    },
                );
            }
        }

        let pmtools_btn_hwnd = st.pmtools_btn_hwnd();
        let should_show_pmtools_btn = st.config.show_pmtools_check_all_button
            && pmtools.is_checkout_open()
            && unsafe { !IsIconic(hwnd(pmtools.pimms_window)).as_bool() }
            && !st.pmtools.has_open_modal_over_pimms()
            && st.pmtools.is_pmtools_foreground(pmtools_btn_hwnd);

        if st.pmtools_btn.is_some() {
            if !should_show_pmtools_btn {
                pmtools_btn_op = PmToolsBtnOp::Hide;
            } else if let Some((px, py, pw, ph)) =
                compute_pmtools_check_all_bounds(&pmtools, &st.config)
            {
                let visual = if st.pmtools_check_all_busy.load(Ordering::SeqCst) {
                    let (done, total) = st.pmtools_check_all_progress.snapshot();
                    CheckAllVisual::Working { done, total }
                } else {
                    let active_feedback = st.pmtools_feedback.lock().ok().and_then(|mut fb| {
                        if let Some((vis, until)) = fb.as_ref() {
                            if Instant::now() < *until {
                                return Some(vis.clone());
                            }
                            *fb = None;
                        }
                        None
                    });
                    active_feedback.unwrap_or(CheckAllVisual::Ready {
                        pending_count: pmtools.pending_count,
                    })
                };
                pmtools_btn_op = PmToolsBtnOp::Update(px, py, pw, ph, visual);
            }
        }
    });

    // Apply Win32 show/move strictly AFTER dropping WORKER borrow!
    match hud_op {
        HudOp::None => {}
        HudOp::Hide => crate::postalmate::hud::hide_hud(),
        HudOp::Update(x, y, w, h, state) => crate::postalmate::hud::update_hud(x, y, w, h, state),
    }
    match qr_alias_btn_op {
        QrAliasBtnOp::None => {}
        QrAliasBtnOp::Hide => hide_qr_alias_btn(),
        QrAliasBtnOp::Update(ax, ay, aw, ah) => update_qr_alias_btn(ax, ay, aw, ah),
    }
    match settings_btn_op {
        SettingsBtnOp::None => {}
        SettingsBtnOp::Hide => hide_settings_btn(),
        SettingsBtnOp::Update(sx, sy, sw, sh) => update_settings_btn(sx, sy, sw, sh),
    }
    match update_banner_op {
        UpdateBannerOp::None => {}
        UpdateBannerOp::Hide => hide_update_banner(),
        UpdateBannerOp::Update(ux, uy, uw, uh, vis) => update_update_banner(ux, uy, uw, uh, vis),
    }
    match pmtools_btn_op {
        PmToolsBtnOp::None => {}
        PmToolsBtnOp::Hide => hide_pmtools_check_all_btn(),
        PmToolsBtnOp::Update(px, py, pw, ph, visual) => {
            update_pmtools_check_all_btn(px, py, pw, ph, visual)
        }
    }

    should_quit
}

fn compute_qr_alias_bounds(
    c: &DropOffControls,
    cfg: &PostalMateConfig,
) -> Option<(i32, i32, i32, i32)> {
    if c.qr_button == 0 {
        return None;
    }
    let qr_rect = get_window_rect(hwnd(c.qr_button))?;
    bounds_above_qr_button(qr_rect, cfg.qr_alias_offset_x, cfg.qr_alias_offset_y)
}

fn compute_pmtools_check_all_bounds(
    c: &PmToolsControls,
    cfg: &PostalMateConfig,
) -> Option<(i32, i32, i32, i32)> {
    // Anchor directly to the right of the "Release to Recipient" button at the exact same height.
    if c.release_button != 0 {
        if let Some(rr) = get_window_rect(hwnd(c.release_button)) {
            let h = (rr.bottom - rr.top).clamp(42, 72);
            let w = PMTOOLS_BTN_WIDTH;
            let x = rr.right + 10 + cfg.pmtools_check_all_offset_x;
            let y = rr.top + cfg.pmtools_check_all_offset_y;
            return Some((x, y, w, h));
        }
    }
    let grid_rect = get_window_rect(hwnd(c.grid))?;
    let x = grid_rect.left + 243 + cfg.pmtools_check_all_offset_x;
    let y = grid_rect.bottom + 33 + cfg.pmtools_check_all_offset_y;
    Some((x, y, PMTOOLS_BTN_WIDTH, PMTOOLS_BTN_HEIGHT))
}

fn compute_other_activities_settings_bounds(c: &DropOffControls) -> Option<(i32, i32, i32, i32)> {
    let tab_rect = get_window_rect(hwnd(c.main_other_activities_tab))?;
    let footer_top = if c.main_ship_footer_panel != 0 {
        get_window_rect(hwnd(c.main_ship_footer_panel))
            .map(|r| r.top)
            .unwrap_or(tab_rect.bottom + 140)
    } else {
        tab_rect.bottom + 140
    };

    let avail_h = footer_top - tab_rect.bottom;
    if avail_h < 56 {
        return None;
    }

    let w = SETTINGS_BTN_WIDTH.min((tab_rect.right - tab_rect.left).max(220));
    let h = SETTINGS_BTN_HEIGHT.min((avail_h - 18).max(52));
    // Align left edge cleanly with the 5 existing buttons on Other Activities (tab_rect.left + 2)
    // and vertically center in the white space between the 5 buttons and the bottom footer bar.
    let x = tab_rect.left + 2;
    let y = tab_rect.bottom + (avail_h - h) / 2;
    Some((x, y, w, h))
}

/// Pure layout helper for the green Update Banner on `TFormMainShip` (Home Screen, all tabs):
/// sits directly below the shipping buttons, immediately to the right of where the
/// `"Postal Pro Settings"` button sits (zero overlap on Other Activities).
fn compute_home_update_banner_bounds(
    page_rect: RECT,
    is_page_control: bool,
    footer_top: i32,
) -> Option<(i32, i32, i32, i32)> {
    let avail_h = footer_top - page_rect.bottom;
    if avail_h < 42 {
        return None;
    }
    // TTabSheet sits 4px inside TPageControl; Settings sits at tab_left + 2 with SETTINGS_BTN_WIDTH.
    let tab_left = if is_page_control {
        page_rect.left + 4
    } else {
        page_rect.left
    };
    let settings_right = tab_left + 2 + SETTINGS_BTN_WIDTH;
    let x = settings_right + 12;
    let max_w = (page_rect.right - x - 4).max(0);
    if max_w < 180 {
        return None;
    }
    let w = UPDATE_BANNER_WIDTH.min(max_w);
    let h = UPDATE_BANNER_HEIGHT.min((avail_h - 14).max(38));
    let y = page_rect.bottom + (avail_h - h) / 2;
    Some((x, y, w, h))
}

/// Pure layout helper for the green Update Banner on `TFormDropOff`:
/// sits in the open white area below `TDBGrid`, to the right of `"No receipts"`, and
/// above the bottom footer bar / Drop-Off HUD.
fn compute_dropoff_update_banner_bounds(
    drop_rect: RECT,
    grid_rect: Option<RECT>,
    no_receipts_rect: Option<RECT>,
    footer_top: i32,
) -> (i32, i32, i32, i32) {
    let w = UPDATE_BANNER_WIDTH;
    let h = UPDATE_BANNER_HEIGHT;
    let min_x = no_receipts_rect
        .map(|r| r.right + 18)
        .unwrap_or(drop_rect.left + 460);
    let preferred_x = grid_rect.map(|r| (r.right - w).max(min_x)).unwrap_or(min_x);
    let x = preferred_x
        .min(drop_rect.right - w - 16)
        .max(drop_rect.left + 16);
    let y = (footer_top - h - 20).max(drop_rect.top + 80);
    (x, y, w, h)
}

/// Pure layout helper for the green Update Banner on any active PostalMate shipping screen:
/// prefers the open left zone of the bottom footer bar (to the left of Back/Next/Cancel/Help),
/// falling back to top-right of the scale header panel or bottom-left of the form.
fn compute_ship_update_banner_bounds(
    form_rect: RECT,
    footer_rect: Option<RECT>,
    footer_left_btn_x: i32,
    header_rect: Option<RECT>,
) -> (i32, i32, i32, i32) {
    let w = UPDATE_BANNER_WIDTH;
    let h = UPDATE_BANNER_HEIGHT;

    if let Some(fr) = footer_rect {
        let open_right = if footer_left_btn_x > fr.left {
            footer_left_btn_x - 14
        } else {
            fr.left + w + 14
        };
        let avail_w = open_right - (fr.left + 14);
        if avail_w >= 210 {
            let bw = w.min(avail_w);
            let bh = h.min((fr.bottom - fr.top - 12).max(38));
            let bx = fr.left + 14;
            let by = fr.top + ((fr.bottom - fr.top) - bh) / 2;
            return (bx, by, bw, bh);
        }
    }

    if let Some(hr) = header_rect {
        let bx = (hr.right - w - 14).max(hr.left + 14);
        let bh = h.min((hr.bottom - hr.top - 12).max(38));
        let by = hr.top + ((hr.bottom - hr.top) - bh) / 2;
        return (bx, by, w, bh);
    }

    (form_rect.left + 16, form_rect.bottom - h - 18, w, h)
}

fn compute_update_banner_bounds(c: &DropOffControls) -> Option<(i32, i32, i32, i32)> {
    // 1. Drop-Off screen (`TFormDropOff`)
    if c.is_dropoff_open() {
        let drop_rect = get_window_rect(hwnd(c.dropoff_window))?;
        let footer_top = if c.footer_panel != 0 {
            get_window_rect(hwnd(c.footer_panel))
                .map(|r| r.top)
                .unwrap_or(drop_rect.bottom - 108)
        } else {
            drop_rect.bottom - 108
        };
        let grid_rect = (c.grid != 0)
            .then(|| get_window_rect(hwnd(c.grid)))
            .flatten();
        let no_rec_rect = (c.no_receipts_checkbox != 0)
            .then(|| get_window_rect(hwnd(c.no_receipts_checkbox)))
            .flatten();
        return Some(compute_dropoff_update_banner_bounds(
            drop_rect,
            grid_rect,
            no_rec_rect,
            footer_top,
        ));
    }

    // 2. Home Screen (`TFormMainShip`, ALL tabs: Ship/Mail, Other Activities, Receive/Hold, Quote, Pack/Crate)
    if c.is_main_ship_visible && c.main_ship_window != 0 {
        let (anchor_rect, is_page_ctrl) = if c.main_page_control != 0 {
            (get_window_rect(hwnd(c.main_page_control))?, true)
        } else if c.main_other_activities_tab != 0 {
            (get_window_rect(hwnd(c.main_other_activities_tab))?, false)
        } else {
            let main_rect = get_window_rect(hwnd(c.main_ship_window))?;
            return Some((
                main_rect.left + 854,
                main_rect.bottom - UPDATE_BANNER_HEIGHT - 160,
                UPDATE_BANNER_WIDTH,
                UPDATE_BANNER_HEIGHT,
            ));
        };
        let footer_top = if c.main_ship_footer_panel != 0 {
            get_window_rect(hwnd(c.main_ship_footer_panel))
                .map(|r| r.top)
                .unwrap_or(anchor_rect.bottom + 140)
        } else {
            anchor_rect.bottom + 140
        };
        return compute_home_update_banner_bounds(anchor_rect, is_page_ctrl, footer_top);
    }

    // 3. Any active shipping screen (`TFormRateComparison`, `TFormCustomerFindMain`, etc.)
    if c.is_shipping_screen_open() {
        let form_rect = get_window_rect(hwnd(c.active_ship_window))?;
        let footer_rect = (c.active_ship_footer_panel != 0)
            .then(|| get_window_rect(hwnd(c.active_ship_footer_panel)))
            .flatten();
        let header_rect = (c.active_ship_header_panel != 0)
            .then(|| get_window_rect(hwnd(c.active_ship_header_panel)))
            .flatten();
        return Some(compute_ship_update_banner_bounds(
            form_rect,
            footer_rect,
            c.active_ship_footer_left_btn_x,
            header_rect,
        ));
    }

    None
}

fn compute_hud_bounds(
    c: &DropOffControls,
    drop_rect: RECT,
    cfg: &PostalMateConfig,
) -> (i32, i32, i32, i32) {
    if c.footer_panel != 0 && c.record_button != 0 {
        if let (Some(fr), Some(rr)) = (
            get_window_rect(hwnd(c.footer_panel)),
            get_window_rect(hwnd(c.record_button)),
        ) {
            if rr.left - fr.left >= 520 {
                let x = fr.left + 12 + cfg.hud_offset_x;
                let y = rr.top + cfg.hud_offset_y;
                let w = ((rr.left - fr.left) - 20).min(840);
                let h = (rr.bottom - rr.top).clamp(82, 92);
                return (x, y, w, h);
            }
        }
    }
    let w = 780;
    let h = 86;
    let x = drop_rect.left + 20 + cfg.hud_offset_x;
    let y = drop_rect.bottom - h - 18 + cfg.hud_offset_y;
    (x, y, w, h)
}

fn is_key_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    target_hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if target_hwnd.0.is_null() || id_object != 0 {
        return;
    }
    WORKER.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = borrow.as_mut() else {
            return;
        };
        if !st.config.enabled || st.bridge.current.process_id == 0 {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(target_hwnd, Some(&mut pid));
        if pid == st.bridge.current.process_id {
            if let Some(msg) = st.bridge.check_and_handle_receipt_options(&st.config) {
                st.set_hud_msg(msg);
            }
            let restore_hwnd = st.qr_hub_restore_hwnd();
            if let Some(msg) = st
                .bridge
                .check_and_handle_ups_ap_error(&st.config, restore_hwnd)
            {
                if st.qr_hub_open {
                    st.qr_hub_grace_until = Some(Instant::now() + Duration::from_millis(1200));
                }
                log_pm(&msg);
            }
        }
    });
}

fn is_modifier_vk(vk: u16) -> bool {
    vk == VK_SHIFT.0
        || vk == VK_LSHIFT.0
        || vk == VK_RSHIFT.0
        || vk == VK_CONTROL.0
        || vk == VK_LCONTROL.0
        || vk == VK_RCONTROL.0
        || vk == VK_MENU.0
        || vk == VK_LMENU.0
        || vk == VK_RMENU.0
        || vk == VK_CAPITAL.0
}

unsafe extern "system" fn kb_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code >= 0 && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN || msg == WM_KEYUP) {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);

        if kb.dwExtraInfo == SYNTHETIC_TAG {
            return CallNextHookEx(HHOOK::default(), code, wparam, lparam);
        }

        let vk = kb.vkCode as u16;

        // While actively capturing an intercepted return QR stream, swallow non-modifier
        // WM_KEYUP events too so PostalMate never sees stray key-ups.
        if msg == WM_KEYUP {
            let swallow_up = WORKER.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|b| {
                        b.as_ref()
                            .map(|st| st.capturing_qr_stream && !is_modifier_vk(vk))
                    })
                    .unwrap_or(false)
            });
            if swallow_up {
                return LRESULT(1);
            }
            return CallNextHookEx(HHOOK::default(), code, wparam, lparam);
        }

        let consumed = WORKER.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = borrow.as_mut() else {
                return false;
            };
            if !st.config.enabled {
                return false;
            }

            let ctrl = is_key_down(VK_CONTROL.0);
            let shift = is_key_down(VK_SHIFT.0);
            let alt = is_key_down(VK_MENU.0);

            // Re-pressing F3 while QR Hub is focused hides QR Hub and returns to PostalMate!
            if !ctrl && !shift && !alt && vk == VK_F3.0 && st.is_app_foreground() {
                st.reset_qr_shadow();
                st.hide_main_window();
                st.emit(PostalMateEvent::HideWindow);
                return st.return_to_postalmate();
            }

            let overlay_hwnds = [
                st.hud_hwnd(),
                st.qr_alias_btn_hwnd(),
                st.settings_btn_hwnd(),
                st.update_banner_hwnd(),
            ];
            if !st.bridge.is_postalmate_foreground(&overlay_hwnds) {
                st.reset_qr_shadow();
                return false;
            }

            // Active streaming QR capture mode (triggered once AFNLF / UNPK- / HR| prefix matched):
            // Swallow every remaining char until Enter so PostalMate's 70-char TEdit never truncates
            // or pops up "Tracking number too long".
            if st.capturing_qr_stream {
                if is_modifier_vk(vk) {
                    return false;
                }
                if vk == VK_ESCAPE.0 {
                    st.reset_qr_shadow();
                    return true;
                }
                if vk == VK_RETURN.0 {
                    let payload = st.qr_shadow_buf.trim().to_string();
                    st.reset_qr_shadow();
                    st.bridge.clear_tracking_edit_async();
                    if !payload.is_empty() {
                        log_pm(&format!("stream-intercepted QR (len={})", payload.len()));
                        st.set_hud_msg("QR captured -> printing & injecting RMA...");
                        st.emit(PostalMateEvent::InterceptedQrScan {
                            raw_payload: payload,
                        });
                    }
                    return true;
                }
                if !ctrl && !alt {
                    if let Some(ch) = translate_vk_to_string(kb.vkCode, kb.scanCode) {
                        st.qr_shadow_buf.push_str(&ch);
                        st.qr_shadow_last_key = Some(Instant::now());
                    }
                }
                return true;
            }

            if st.bridge.current.is_dropoff_open() {
                // F3 ONLY summons QR Hub when on PostalMate's Drop-Off screen!
                if !ctrl && !shift && !alt && vk == VK_F3.0 {
                    st.reset_qr_shadow();
                    st.summon_main_window(PostalMateEvent::SummonQrHub, Some("QR Hub opened (F3)"));
                    return true;
                }

                if !st.bridge.has_open_modal_over_dropoff() {
                    // Shadow printable keystrokes in TrackingEdit to detect unambiguous QR prefixes
                    // (AFNLF / UNPK- / HR|) at char 3-5 BEFORE PostalMate's 70-char limit!
                    if !ctrl && !alt && !is_modifier_vk(vk) && st.bridge.is_tracking_edit_focused()
                    {
                        if vk == VK_BACK.0 || vk == VK_DELETE.0 {
                            if vk == VK_BACK.0 {
                                st.qr_shadow_buf.pop();
                                st.qr_shadow_last_key = Some(Instant::now());
                            }
                        } else if vk == VK_RETURN.0 {
                            st.reset_qr_shadow();
                            if st.config.intercept_qr_in_postalmate {
                                if let Some(raw_payload) = st.bridge.try_intercept_tracking_enter()
                                {
                                    log_pm(&format!(
                                        "enter-intercepted QR (len={})",
                                        raw_payload.len()
                                    ));
                                    st.set_hud_msg("QR detected -> printing & injecting RMA...");
                                    st.emit(PostalMateEvent::InterceptedQrScan { raw_payload });
                                    return true;
                                }
                            }
                        } else if let Some(ch) = translate_vk_to_string(kb.vkCode, kb.scanCode) {
                            if st.config.intercept_qr_in_postalmate {
                                if st
                                    .qr_shadow_last_key
                                    .is_some_and(|t| t.elapsed() > Duration::from_millis(800))
                                {
                                    st.qr_shadow_buf.clear();
                                }
                                st.qr_shadow_buf.push_str(&ch);
                                st.qr_shadow_last_key = Some(Instant::now());

                                if is_streaming_qr_prefix(&st.qr_shadow_buf) {
                                    st.capturing_qr_stream = true;
                                    st.bridge.clear_tracking_edit_async();
                                    log_pm(&format!(
                                        "streaming QR capture armed on prefix len={}",
                                        st.qr_shadow_buf.len()
                                    ));
                                    return true;
                                }
                            }
                        }
                    }

                    // Ctrl+Enter -> Record & Print immediately
                    if ctrl && !shift && !alt && vk == VK_RETURN.0 {
                        if let Some(m) = st.bridge.trigger_record(false) {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Ctrl+Shift+Enter -> Record & SHOW Email popup
                    if ctrl && shift && !alt && vk == VK_RETURN.0 {
                        if let Some(m) = st.bridge.trigger_record(true) {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Ctrl+Q -> PostalMate native QR code menu
                    if ctrl && !shift && !alt && vk == VK_Q.0 {
                        if let Some(m) = st.bridge.trigger_pm_qr() {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Ctrl+R -> Toggle Yes/No receipts
                    if ctrl && !shift && !alt && vk == VK_R.0 {
                        if let Some(m) = st.bridge.toggle_no_receipts() {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Ctrl+D -> Delete selected item
                    if ctrl && !shift && !alt && vk == VK_D.0 {
                        if let Some(m) = st.bridge.trigger_delete() {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Ctrl+L or F2 -> Focus tracking scan box
                    if (ctrl && !shift && !alt && vk == VK_L.0)
                        || (!ctrl && !shift && !alt && vk == VK_F2.0)
                    {
                        if let Some(m) = st.bridge.focus_tracking_input() {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // F4 -> Open Carrier dropdown on active row
                    if !ctrl && !shift && !alt && vk == VK_F4.0 {
                        if let Some(m) = st.bridge.trigger_carrier_dropdown(&st.config) {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Esc -> Close Drop-Off screen (only if no dropdown is open)
                    if !ctrl
                        && !shift
                        && !alt
                        && vk == VK_ESCAPE.0
                        && !is_grid_popup_open(st.bridge.current.process_id)
                    {
                        if let Some(m) = st.bridge.trigger_close() {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }
                }
            }

            false
        });

        if consumed {
            return LRESULT(1);
        }
    }

    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_update_banner_sits_below_shipping_buttons_beside_settings() {
        // Measured live TFormMainShip TPageControl rect (547,451)-(1450,734) and footer top 875.
        let page_ctrl = RECT {
            left: 547,
            top: 451,
            right: 1450,
            bottom: 734,
        };
        let (x, y, w, h) =
            compute_home_update_banner_bounds(page_ctrl, true, 875).expect("banner should fit");

        // Settings button occupies x=553..842 (289px wide); banner starts at 854 with 12px gap.
        let settings_right = (page_ctrl.left + 4) + 2 + SETTINGS_BTN_WIDTH;
        assert_eq!(x, settings_right + 12);
        assert_eq!(w, UPDATE_BANNER_WIDTH);
        assert_eq!(h, UPDATE_BANNER_HEIGHT);
        assert!(y > page_ctrl.bottom);
        assert!(y + h < 875);
        assert!(x + w <= page_ctrl.right);
    }

    #[test]
    fn dropoff_update_banner_clears_no_receipts_grid_and_footer() {
        let drop = RECT {
            left: 0,
            top: 0,
            right: 1680,
            bottom: 1002,
        };
        let grid = RECT {
            left: 196,
            top: 272,
            right: 936,
            bottom: 631,
        };
        let no_rec = RECT {
            left: 194,
            top: 747,
            right: 434,
            bottom: 776,
        };
        let (x, y, w, h) =
            compute_dropoff_update_banner_bounds(drop, Some(grid), Some(no_rec), 872);
        assert!(x >= no_rec.right + 18);
        assert!(y >= grid.bottom);
        assert!(y + h < 872);
        assert_eq!(w, UPDATE_BANNER_WIDTH);
        assert_eq!(h, UPDATE_BANNER_HEIGHT);
    }

    #[test]
    fn ship_screen_update_banner_docks_in_open_left_footer_clear_of_back_button() {
        let form = RECT {
            left: 0,
            top: 0,
            right: 1680,
            bottom: 1002,
        };
        let footer = RECT {
            left: 147,
            top: 872,
            right: 1533,
            bottom: 977,
        };
        let (x, y, w, h) = compute_ship_update_banner_bounds(form, Some(footer), 756, None);
        assert_eq!(x, footer.left + 14);
        assert!(x + w < 756);
        assert!(y >= footer.top);
        assert!(y + h <= footer.bottom);
    }
}
