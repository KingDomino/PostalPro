//! Dedicated Win32 message-pump thread for PostalMate hooks, `SetWinEventHook` dialog
//! watcher, native HUD bar, and bidirectional channel communication with QR Hub's UI.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_D, VK_ESCAPE, VK_F2, VK_F3, VK_F4, VK_L,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_Q, VK_R, VK_RCONTROL, VK_RETURN, VK_RMENU,
    VK_RSHIFT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, GetWindowThreadProcessId, IsIconic, KillTimer,
    PostQuitMessage, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    EVENT_OBJECT_SHOW, EVENT_SYSTEM_DIALOGSTART, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONUP, WM_SYSKEYDOWN, WM_TIMER,
};

use crate::config::PostalMateConfig;
use crate::postalmate::bridge::{
    bring_window_to_front, find_window_by_title, get_window_rect, hwnd, is_grid_popup_open,
    translate_vk_to_string, PostalMateBridge, SYNTHETIC_TAG,
};
use crate::postalmate::hud::{HudAction, HudState, HudWindow};
use crate::postalmate::{
    is_streaming_qr_prefix, PostalMateCommand, PostalMateEvent, PostalMateStatus,
};

const POLL_TIMER_ID: usize = 0x5152_4842; // "QRHB"

fn log_pm(msg: &str) {
    if let Some(dir) = crate::config::config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("postalmate.log");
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
    hud: Option<HudWindow>,
    qrhub_hwnd: isize,
    evt_tx: Sender<PostalMateEvent>,
    wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
    last_status: PostalMateStatus,
    hud_message: Option<(String, Instant)>,
    /// Live shadow buffer of characters typed into `TrackingEdit` so we can detect an
    /// unambiguous return QR prefix (`AFNLF`, `UNPK-`, `HR|`) within 3-5 chars and swallow
    /// the rest of the stream before PostalMate's 70-char TEdit limit triggers an error.
    qr_shadow_buf: String,
    qr_shadow_last_key: Option<Instant>,
    capturing_qr_stream: bool,
    kb_hook: HHOOK,
    mouse_hook: HHOOK,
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

    fn summon_qr_hub(&mut self) {
        if self.qrhub_hwnd == 0 {
            if let Some(found) = find_window_by_title("QR Hub") {
                self.qrhub_hwnd = found.0 as isize;
            }
        }
        if self.qrhub_hwnd != 0 {
            bring_window_to_front(hwnd(self.qrhub_hwnd));
        }
        self.emit(PostalMateEvent::SummonQrHub);
        self.set_hud_msg("QR Hub opened (F3)");
    }

    fn reset_qr_shadow(&mut self) {
        self.qr_shadow_buf.clear();
        self.qr_shadow_last_key = None;
        self.capturing_qr_stream = false;
    }

    fn is_qrhub_foreground(&mut self) -> bool {
        if self.qrhub_hwnd == 0 {
            if let Some(found) = find_window_by_title("QR Hub") {
                self.qrhub_hwnd = found.0 as isize;
            }
        }
        if self.qrhub_hwnd == 0 {
            return false;
        }
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        fg.0 as isize == self.qrhub_hwnd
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
        if c.main_ship_window != 0 {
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
    let hmod = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let kb_hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hmod, 0).unwrap_or_default()
    };
    let mouse_hook = unsafe {
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hmod, 0).unwrap_or_default()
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
        hud,
        qrhub_hwnd: 0,
        evt_tx,
        wake_ui,
        last_status: PostalMateStatus::default(),
        hud_message: None,
        qr_shadow_buf: String::new(),
        qr_shadow_last_key: None,
        capturing_qr_stream: false,
        kb_hook,
        mouse_hook,
        dlg_hook,
        show_hook,
    };

    WORKER.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    let timer = unsafe { SetTimer(HWND(std::ptr::null_mut()), POLL_TIMER_ID, 75, None) };
    log_pm(&format!(
        "worker started: timer={timer} kb=0x{:X} mouse=0x{:X} dlg=0x{:X} show=0x{:X}",
        kb_hook.0 as usize, mouse_hook.0 as usize, dlg_hook.0 as usize, show_hook.0 as usize
    ));

    // Run an immediate initial tick so PostalMate PID & Drop-Off controls are discovered at t=0.
    let _ = process_tick(&cmd_rx);

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0).as_bool() } {
        // NOTE: When hWnd is NULL, Win32 SetTimer ignores nIDEvent and generates a new timer ID
        // returned in `timer`. Always match against `timer`, never POLL_TIMER_ID!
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
        if let Some(st) = cell.borrow_mut().take() {
            unsafe {
                if !st.kb_hook.0.is_null() {
                    let _ = UnhookWindowsHookEx(st.kb_hook);
                }
                if !st.mouse_hook.0.is_null() {
                    let _ = UnhookWindowsHookEx(st.mouse_hook);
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

    let mut should_quit = false;
    let mut hud_op = HudOp::None;

    WORKER.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = borrow.as_mut() else {
            return;
        };

        // 1. Drain commands from QR Hub UI
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                PostalMateCommand::UpdateConfig(cfg) => {
                    st.config = cfg;
                }
                PostalMateCommand::RegisterQrHubWindow(raw) => {
                    st.qrhub_hwnd = raw;
                }
                PostalMateCommand::InjectTracking {
                    text,
                    return_focus_to_postalmate,
                } => {
                    if !st.config.enabled || !st.config.auto_inject_dropoff {
                        continue;
                    }
                    match st.bridge.inject_tracking(&text, return_focus_to_postalmate) {
                        Ok(msg) => {
                            log_pm("inject_tracking: ok");
                            st.set_hud_msg(format!("Injected {text} -> OK"));
                            st.emit(PostalMateEvent::InjectionResult {
                                text,
                                injected: true,
                                message: msg,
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
                PostalMateCommand::SummonPostalMateDropOff => {
                    let _ = st.bridge.open_dropoff_from_main();
                }
                PostalMateCommand::Shutdown => {
                    should_quit = true;
                    return;
                }
            }
        }

        if !st.config.enabled {
            hud_op = HudOp::Hide;
            return;
        }

        // 2. Refresh live PostalMate window & controls
        let c = st.bridge.refresh();

        // Auto-expire stale QR shadow/capture buffer after 1.5s of inactivity
        if let Some(last) = st.qr_shadow_last_key {
            if last.elapsed() > Duration::from_millis(1500) {
                st.reset_qr_shadow();
            }
        }

        // 3. Handle Receipt Options auto-skip safety net
        if let Some(msg) = st.bridge.check_and_handle_receipt_options(&st.config) {
            st.set_hud_msg(msg);
        }

        // 4. Process any HUD button clicks or drag deltas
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
                HudAction::RecordPrint => {
                    if let Some(m) = st.bridge.trigger_record(false) {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::RecordEmail => {
                    if let Some(m) = st.bridge.trigger_record(true) {
                        st.set_hud_msg(m);
                    }
                }
                HudAction::SummonQrHub => st.summon_qr_hub(),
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
                    if let Some(m) = st.bridge.trigger_carrier_dropdown(false, 0, 0, &st.config) {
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
                HudAction::ToggleDropdownFix => {
                    st.config.fix_carrier_dropdown = !st.config.fix_carrier_dropdown;
                    let on = st.config.fix_carrier_dropdown;
                    st.set_hud_msg(if on {
                        "1-click carrier dropdown: ON"
                    } else {
                        "1-click carrier dropdown: OFF"
                    });
                    st.emit(PostalMateEvent::ConfigUpdated(st.config.clone()));
                }
            }
        }

        // 5. Emit connection status updates when changed
        let cur_status = PostalMateStatus {
            postalmate_running: c.process_id != 0,
            dropoff_open: c.is_dropoff_open(),
            last_message: st.hud_message.as_ref().map(|(m, _)| m.clone()),
        };
        if cur_status.postalmate_running != st.last_status.postalmate_running
            || cur_status.dropoff_open != st.last_status.dropoff_open
        {
            log_pm(&format!(
                "status: running={} dropoff_open={} pid={}",
                cur_status.postalmate_running, cur_status.dropoff_open, c.process_id
            ));
            st.last_status = cur_status.clone();
            st.emit(PostalMateEvent::Status(cur_status));
        }

        // 6. Compute HUD placement / visibility (actual SetWindowPos/ShowWindow runs AFTER dropping WORKER borrow!)
        let hud_hwnd = st.hud_hwnd();
        let should_show = st.config.show_dropoff_hud
            && c.is_dropoff_open()
            && unsafe { !IsIconic(hwnd(c.dropoff_window)).as_bool() }
            && !st.bridge.has_open_modal_over_dropoff()
            && st.bridge.is_postalmate_foreground(hud_hwnd);

        if st.hud.is_some() {
            if !should_show {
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
                        dropdown_fix: st.config.fix_carrier_dropdown,
                        status_text,
                        status_highlight,
                    },
                );
            }
        }
    });

    // Apply HUD Win32 show/move strictly AFTER dropping WORKER borrow!
    match hud_op {
        HudOp::None => {}
        HudOp::Hide => crate::postalmate::hud::hide_hud(),
        HudOp::Update(x, y, w, h, state) => crate::postalmate::hud::update_hud(x, y, w, h, state),
    }

    should_quit
}

fn compute_hud_bounds(
    c: &crate::postalmate::bridge::DropOffControls,
    drop_rect: windows::Win32::Foundation::RECT,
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
                    .and_then(|b| b.as_ref().map(|st| st.capturing_qr_stream && !is_modifier_vk(vk)))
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

            // Re-pressing F3 while QR Hub is focused returns straight back to PostalMate!
            if !ctrl && !shift && !alt && vk == VK_F3.0 && st.is_qrhub_foreground() {
                st.reset_qr_shadow();
                return st.return_to_postalmate();
            }

            let hud_hwnd = st.hud_hwnd();
            if !st.bridge.is_postalmate_foreground(hud_hwnd) {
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

            // F3 anywhere in PostalMate -> Summon QR Hub window cleanly!
            if !ctrl && !shift && !alt && vk == VK_F3.0 {
                st.reset_qr_shadow();
                st.summon_qr_hub();
                return true;
            }

            if st.bridge.current.is_dropoff_open() {
                if !st.bridge.has_open_modal_over_dropoff() {
                    // Shadow printable keystrokes in TrackingEdit to detect unambiguous QR prefixes
                    // (AFNLF / UNPK- / HR|) at char 3-5 BEFORE PostalMate's 70-char limit!
                    if st.config.intercept_qr_in_postalmate
                        && !ctrl
                        && !alt
                        && !is_modifier_vk(vk)
                        && st.bridge.is_tracking_edit_focused()
                    {
                        if vk == VK_BACK.0 {
                            st.qr_shadow_buf.pop();
                            st.qr_shadow_last_key = Some(Instant::now());
                        } else if vk == VK_RETURN.0 {
                            st.reset_qr_shadow();
                            if let Some(raw_payload) = st.bridge.try_intercept_tracking_enter() {
                                log_pm(&format!("enter-intercepted QR (len={})", raw_payload.len()));
                                st.set_hud_msg("QR detected -> printing & injecting RMA...");
                                st.emit(PostalMateEvent::InterceptedQrScan { raw_payload });
                                return true;
                            }
                        } else if let Some(ch) = translate_vk_to_string(kb.vkCode, kb.scanCode) {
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
                                // Swallow this triggering char (and all remaining chars until Enter)
                                return true;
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
                        if let Some(m) = st.bridge.trigger_carrier_dropdown(false, 0, 0, &st.config)
                        {
                            st.set_hud_msg(m);
                        }
                        return true;
                    }

                    // Esc -> Close Drop-Off screen (only if no dropdown is open)
                    if !ctrl && !shift && !alt && vk == VK_ESCAPE.0 {
                        if !is_grid_popup_open(st.bridge.current.process_id) {
                            if let Some(m) = st.bridge.trigger_close() {
                                st.set_hud_msg(m);
                            }
                            return true;
                        }
                    }
                }
            } else {
                // On PostalMate main screen: Ctrl+Shift+D opens Drop-Off directly
                if ctrl && shift && !alt && vk == VK_D.0 {
                    let _ = st.bridge.open_dropoff_from_main();
                    return true;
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

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == WM_LBUTTONUP {
        let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if ms.dwExtraInfo != SYNTHETIC_TAG {
            WORKER.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(st) = borrow.as_mut() else {
                    return;
                };
                if !st.config.enabled || !st.config.fix_carrier_dropdown {
                    return;
                }
                let hud_hwnd = st.hud_hwnd();
                if st.bridge.is_postalmate_foreground(hud_hwnd)
                    && st
                        .bridge
                        .is_point_in_carrier_zone(ms.pt.x, ms.pt.y, &st.config)
                {
                    if let Some(m) = st.bridge.trigger_carrier_dropdown(
                        true,
                        ms.pt.x,
                        ms.pt.y,
                        &st.config,
                    ) {
                        st.set_hud_msg(m);
                    }
                }
            });
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}
