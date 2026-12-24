//! Pure Win32 PostalMate (`PM_Win.exe`) bridge: resilient multi-PID discovery,
//! timeout-safe cross-process window inspection (never stalls hook threads during
//! PostalMate close/reopen), direct tracking/RMA injection, seamless return-QR
//! interception, `F4` carrier dropdown opener, and verified `TFormPMReceiptPrintConfirm`
//! (`Receipt Options`) auto-skip.

use std::collections::HashSet;
use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Descendants};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, IsWindowEnabled, SendInput, SetFocus,
    ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, VIRTUAL_KEY, VK_CAPITAL,
    VK_DOWN, VK_MENU, VK_NUMLOCK, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumChildWindows, EnumWindows, GetClassNameW,
    GetCursorPos, GetDlgCtrlID, GetForegroundWindow, GetGUIThreadInfo, GetMenu, GetParent,
    GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow,
    IsIconic, IsWindow, IsWindowVisible, PostMessageW, SendMessageTimeoutW, SetCursorPos,
    SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    WindowFromPoint, GUITHREADINFO, GWL_EXSTYLE, SMTO_ABORTIFHUNG, SMTO_BLOCK, SPI_GETWORKAREA,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE,
    SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_COMMAND, WM_GETTEXT, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_SETTEXT, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};

use crate::config::PostalMateConfig;
use crate::postalmate::should_auto_intercept_in_postalmate;
use crate::wide::to_wide_null;

pub const SYNTHETIC_TAG: usize = 0x5050_524F; // "PPRO"

const BM_GETCHECK: u32 = 0x00F0;
const BM_CLICK: u32 = 0x00F5;
const BST_CHECKED: usize = 1;
const EM_SETSEL: u32 = 0x00B1;
const WM_CLEAR: u32 = 0x0303;
const EN_CHANGE: usize = 0x0300;
const MK_LBUTTON: usize = 0x0001;
const CROSS_PROC_TIMEOUT_MS: u32 = 50;

#[derive(Debug, Clone, Default)]
pub struct DropOffControls {
    pub process_id: u32,
    pub dropoff_window: isize,
    pub main_ship_window: isize,
    pub is_main_ship_visible: bool,
    pub main_page_control: isize,
    pub main_other_activities_tab: isize,
    pub main_ship_footer_panel: isize,
    pub active_ship_window: isize,
    pub active_ship_footer_panel: isize,
    pub active_ship_footer_left_btn_x: i32,
    pub active_ship_header_panel: isize,
    pub ship_to_window: isize,
    pub tracking_edit: isize,
    pub ok_button: isize,
    pub qr_button: isize,
    pub grid: isize,
    pub delete_button: isize,
    pub no_receipts_checkbox: isize,
    pub record_button: isize,
    pub close_button: isize,
    pub footer_panel: isize,
    pub main_dropoff_button: isize,
}

impl DropOffControls {
    pub fn is_dropoff_open(&self) -> bool {
        let h = hwnd(self.dropoff_window);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() }
    }

    pub fn is_shipping_screen_open(&self) -> bool {
        let h = hwnd(self.active_ship_window);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() }
    }

    pub fn is_record_enabled(&self) -> bool {
        let h = hwnd(self.record_button);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowEnabled(h).as_bool() }
    }

    pub fn is_delete_enabled(&self) -> bool {
        let h = hwnd(self.delete_button);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowEnabled(h).as_bool() }
    }

    pub fn is_no_receipts_checked(&self) -> bool {
        is_checkbox_checked_safe(hwnd(self.no_receipts_checkbox))
    }
}

pub struct PostalMateBridge {
    pub current: DropOffControls,
    dismissed_dialogs: HashSet<isize>,
    allow_email_popup_until: Option<Instant>,
    recent_dropoff_until: Option<Instant>,
    ship_to_form_hwnd: isize,
    ship_to_entered_at: Option<Instant>,
    ship_to_checked_for_visit: bool,
    dropdown_busy: Arc<AtomicBool>,
}

impl PostalMateBridge {
    pub fn new() -> Self {
        Self {
            current: DropOffControls::default(),
            dismissed_dialogs: HashSet::new(),
            allow_email_popup_until: None,
            recent_dropoff_until: None,
            ship_to_form_hwnd: 0,
            ship_to_entered_at: None,
            ship_to_checked_for_visit: false,
            dropdown_busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Clears all cached window handles and per-session dialog state when PostalMate
    /// closes or restarts with a new PID.
    pub fn reset_for_restart(&mut self) {
        self.current = DropOffControls::default();
        self.dismissed_dialogs.clear();
        self.allow_email_popup_until = None;
        self.recent_dropoff_until = None;
        self.ship_to_form_hwnd = 0;
        self.ship_to_entered_at = None;
        self.ship_to_checked_for_visit = false;
    }

    pub fn refresh(&mut self) -> DropOffControls {
        let pids = find_all_postalmate_pids();
        if pids.is_empty() {
            if self.current.process_id != 0 {
                self.reset_for_restart();
            }
            return self.current.clone();
        }

        // Choose the active PM_Win.exe PID that actually owns live PostalMate forms
        // (avoids latching onto an exiting/zombie PM_Win.exe during restart).
        let pid = select_active_postalmate_pid(&pids);
        if self.current.process_id != 0 && self.current.process_id != pid {
            self.reset_for_restart();
        }

        let mut c = DropOffControls {
            process_id: pid,
            ..Default::default()
        };

        for h in enum_process_top_windows(pid, false) {
            if unsafe { IsHungAppWindow(h).as_bool() } {
                continue;
            }
            let cls = get_class_name(h);
            if cls == "TFormDropOff" && unsafe { IsWindowVisible(h).as_bool() } {
                c.dropoff_window = h.0 as isize;
            } else if cls == "TFormMainShip" {
                c.main_ship_window = h.0 as isize;
                c.is_main_ship_visible = unsafe { IsWindowVisible(h).as_bool() };
            } else {
                if cls == "TFormShipToFindMain" && unsafe { IsWindowVisible(h).as_bool() } {
                    c.ship_to_window = h.0 as isize;
                }
                if c.active_ship_window == 0
                    && unsafe { IsWindowVisible(h).as_bool() }
                    && cls.starts_with("TForm")
                    && !is_ignored_auxiliary_class(&cls)
                    && unsafe { !GetMenu(h).0.is_null() }
                {
                    c.active_ship_window = h.0 as isize;
                }
            }
        }

        if c.dropoff_window != 0 {
            self.recent_dropoff_until = Some(Instant::now() + Duration::from_secs(10));
            populate_dropoff_children(&mut c);
            if c.dropoff_window == self.current.dropoff_window {
                preserve_live_dropoff_children(&mut c, &self.current);
            }
        }

        if c.main_ship_window != 0 && c.is_main_ship_visible && c.dropoff_window == 0 {
            populate_main_ship_children(&mut c);
        }

        if c.dropoff_window == 0 && !c.is_main_ship_visible && c.active_ship_window != 0 {
            populate_active_ship_chrome(&mut c);
        }

        self.dismissed_dialogs
            .retain(|&raw| unsafe { IsWindow(hwnd(raw)).as_bool() });
        self.current = c.clone();
        c
    }

    pub fn is_postalmate_foreground(&self, overlay_hwnds: &[HWND]) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.0.is_null() {
            return false;
        }
        if overlay_hwnds.iter().any(|&h| !h.0.is_null() && fg == h) {
            return true;
        }
        if self.current.process_id == 0 {
            return false;
        }
        let mut fg_pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        }
        fg_pid == self.current.process_id
    }

    pub fn has_open_modal_over_main_ship(&self) -> bool {
        if !self.current.is_main_ship_visible || self.current.main_ship_window == 0 {
            return false;
        }
        let main = hwnd(self.current.main_ship_window);
        if unsafe { !IsWindowEnabled(main).as_bool() } {
            return true;
        }
        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if raw == self.current.main_ship_window {
                break;
            }
            if unsafe { !IsWindowEnabled(h).as_bool() } {
                continue;
            }
            if is_non_modal_overlay_window(h) {
                continue;
            }
            let cls = get_class_name(h);
            if is_ignored_auxiliary_class(&cls) {
                continue;
            }
            return true;
        }
        false
    }

    pub fn has_open_modal_over_dropoff(&self) -> bool {
        if !self.current.is_dropoff_open() {
            return false;
        }
        if unsafe { !IsWindowEnabled(hwnd(self.current.dropoff_window)).as_bool() } {
            return true;
        }
        // EnumWindows walks top-to-bottom in Z-order; anything below dropoff_window is behind it
        // (for example, TFormRateComparison when Drop-Off was opened mid-shipment).
        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if raw == self.current.dropoff_window {
                break;
            }
            if raw == self.current.main_ship_window || raw == self.current.active_ship_window {
                continue;
            }
            if unsafe { !IsWindowEnabled(h).as_bool() } {
                continue;
            }
            if is_non_modal_overlay_window(h) {
                continue;
            }
            let cls = get_class_name(h);
            if is_ignored_auxiliary_class(&cls) {
                continue;
            }
            return true;
        }
        false
    }

    pub fn has_open_modal_over_shipping_screen(&self) -> bool {
        if !self.current.is_shipping_screen_open() {
            return false;
        }
        if unsafe { !IsWindowEnabled(hwnd(self.current.active_ship_window)).as_bool() } {
            return true;
        }
        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if raw == self.current.active_ship_window {
                break;
            }
            if raw == self.current.main_ship_window {
                continue;
            }
            if unsafe { !IsWindowEnabled(h).as_bool() } {
                continue;
            }
            if is_non_modal_overlay_window(h) {
                continue;
            }
            let cls = get_class_name(h);
            if is_ignored_auxiliary_class(&cls) {
                continue;
            }
            return true;
        }
        false
    }

    /// Returns `true` if PostalMate's Drop-Off `TrackingEdit` currently has keyboard focus.
    pub fn is_tracking_edit_focused(&self) -> bool {
        if !self.current.is_dropoff_open() || self.current.tracking_edit == 0 {
            return false;
        }
        let drop_hwnd = hwnd(self.current.dropoff_window);
        if unsafe { !IsWindowEnabled(drop_hwnd).as_bool() } {
            return false;
        }
        get_focused_child_in_window(drop_hwnd).0 as isize == self.current.tracking_edit
    }

    /// Asynchronously clears PostalMate's `TrackingEdit` (safe to call from `WH_KEYBOARD_LL`
    /// without blocking on `SendMessageW`).
    pub fn clear_tracking_edit_async(&self) {
        if self.current.tracking_edit == 0 {
            return;
        }
        let edit = hwnd(self.current.tracking_edit);
        unsafe {
            let _ = PostMessageW(edit, EM_SETSEL, WPARAM(0), LPARAM(-1));
            let _ = PostMessageW(edit, WM_CLEAR, WPARAM(0), LPARAM(0));
        }
    }

    /// Checks if PostalMate's `TrackingEdit` currently has keyboard focus and contains an
    /// unambiguous return QR code (`AFNLFBF|`, `AFNLF|`, `HR|`, `UNPK-`). If so, clears
    /// `TrackingEdit` immediately and returns the raw scanned payload for QR Hub to handle.
    pub fn try_intercept_tracking_enter(&self) -> Option<String> {
        if !self.current.is_dropoff_open() || self.current.tracking_edit == 0 {
            return None;
        }
        let drop_hwnd = hwnd(self.current.dropoff_window);
        if unsafe { !IsWindowEnabled(drop_hwnd).as_bool() } {
            return None;
        }

        let focused = get_focused_child_in_window(drop_hwnd);
        if focused.0 as isize != self.current.tracking_edit {
            return None;
        }

        let edit_hwnd = hwnd(self.current.tracking_edit);
        let text = get_window_text_safe(edit_hwnd);
        if !should_auto_intercept_in_postalmate(&text) {
            return None;
        }

        // Immediately clear raw QR payload from TrackingEdit so PostalMate never ingests it.
        set_edit_text(edit_hwnd, "");
        Some(text)
    }

    /// Injects an extracted RMA or tracking string directly into PostalMate's Drop-Off
    /// `TrackingEdit` and clicks `OK` (never touching the user's clipboard).
    ///
    /// When `set_carrier_ups` is `true` (all non-`1Z` QR Hub codes), also switches the newly
    /// added row's Carrier column from `Auto-Detect` to `UPS` and automatically accepts
    /// PostalMate's `"Confirm"` warning dialog (`"This does not appear to be a valid tracking
    /// number for UPS..."`).
    ///
    /// When `stay_in_qr_hub` is `true`, restores foreground focus right back to `app_hwnd`
    /// (Postal Pro / QR Hub) once done so back-to-back QR scanning stays uninterrupted.
    /// Prepares Drop-Off controls for injection (opening Drop-Off if needed) without blocking
    /// the hook thread on long UI automation waits.
    pub fn prepare_dropoff_for_inject(&mut self) -> Result<DropOffControls, String> {
        let mut c = self.refresh();
        if c.process_id == 0 {
            return Err("PostalMate is not running".to_string());
        }

        // If Drop-Off is not yet open, open it from the main home screen automatically
        // (never mid-shipment, since PostalMate shares one shipment session).
        if !c.is_dropoff_open() && self.open_dropoff() {
            for _ in 0..24 {
                thread::sleep(Duration::from_millis(50));
                c = self.refresh();
                if c.is_dropoff_open() && c.tracking_edit != 0 && c.ok_button != 0 {
                    break;
                }
            }
        }

        if !c.is_dropoff_open() || c.tracking_edit == 0 || c.ok_button == 0 {
            return Err("PostalMate Drop-Off screen is not open".to_string());
        }
        if unsafe { !IsWindowEnabled(hwnd(c.dropoff_window)).as_bool() } {
            return Err("PostalMate has a modal dialog open".to_string());
        }
        Ok(c)
    }

    pub fn trigger_record(&mut self, request_email_popup: bool) -> Option<String> {
        let c = self.refresh();
        if !c.is_dropoff_open() {
            return None;
        }
        if !c.is_record_enabled() {
            return Some("Scan a package first".to_string());
        }
        if request_email_popup {
            self.allow_email_popup_until = Some(Instant::now() + Duration::from_secs(15));
        } else {
            self.allow_email_popup_until = None;
        }
        let _ = unsafe { PostMessageW(hwnd(c.record_button), BM_CLICK, WPARAM(0), LPARAM(0)) };
        Some(if request_email_popup {
            "Recording (Email prompt shown)...".to_string()
        } else if c.is_no_receipts_checked() {
            "Recording (No receipt)...".to_string()
        } else {
            "Recording & printing...".to_string()
        })
    }

    pub fn trigger_pm_qr(&mut self) -> Option<String> {
        let c = self.refresh();
        if !c.is_dropoff_open() || c.qr_button == 0 {
            return None;
        }
        let btn = hwnd(c.qr_button);
        if unsafe { !IsWindowEnabled(btn).as_bool() } {
            return Some("PM QR button disabled".to_string());
        }
        let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
        Some("Opening PostalMate QR menu...".to_string())
    }

    pub fn toggle_no_receipts(&mut self) -> Option<String> {
        let c = self.refresh();
        if !c.is_dropoff_open() || c.no_receipts_checkbox == 0 {
            return None;
        }
        let was_checked = c.is_no_receipts_checked();
        let _ =
            unsafe { PostMessageW(hwnd(c.no_receipts_checkbox), BM_CLICK, WPARAM(0), LPARAM(0)) };
        let drop_raw = c.dropoff_window;
        let edit_raw = c.tracking_edit;
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            let drop = hwnd(drop_raw);
            let edit = hwnd(edit_raw);
            if unsafe { IsWindow(drop).as_bool() && IsWindowEnabled(drop).as_bool() } {
                focus_control(drop, edit);
            }
        });
        Some(if was_checked {
            "Receipt mode: PRINT".to_string()
        } else {
            "Receipt mode: NO RECEIPT".to_string()
        })
    }

    pub fn trigger_delete(&mut self) -> Option<String> {
        let c = self.refresh();
        if !c.is_dropoff_open() || !c.is_delete_enabled() {
            return Some("No item selected to delete".to_string());
        }
        let _ = unsafe { PostMessageW(hwnd(c.delete_button), BM_CLICK, WPARAM(0), LPARAM(0)) };
        let drop_raw = c.dropoff_window;
        let edit_raw = c.tracking_edit;
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            let drop = hwnd(drop_raw);
            let edit = hwnd(edit_raw);
            if unsafe { IsWindow(drop).as_bool() && IsWindowEnabled(drop).as_bool() } {
                focus_control(drop, edit);
            }
        });
        Some("Deleted selected item".to_string())
    }

    pub fn trigger_close(&mut self) -> Option<String> {
        let c = self.refresh();
        if !c.is_dropoff_open() || c.close_button == 0 || self.has_open_modal_over_dropoff() {
            return None;
        }
        let _ = unsafe { PostMessageW(hwnd(c.close_button), BM_CLICK, WPARAM(0), LPARAM(0)) };
        Some("Closing Drop-Off...".to_string())
    }

    pub fn focus_tracking_input(&self) -> Option<String> {
        if !self.current.is_dropoff_open() || self.current.tracking_edit == 0 {
            return None;
        }
        let drop = hwnd(self.current.dropoff_window);
        let edit = hwnd(self.current.tracking_edit);
        if unsafe { !IsWindowEnabled(drop).as_bool() } {
            return None;
        }
        focus_control(drop, edit);
        let _ = unsafe { PostMessageW(edit, EM_SETSEL, WPARAM(0), LPARAM(-1)) };
        Some("Scan box focused".to_string())
    }

    /// Opens PostalMate's Drop-Off screen strictly from the visible main shipping screen
    /// (`TFormMainShip`) when no shipment is in progress — never mid-shipment.
    pub fn open_dropoff(&mut self) -> bool {
        let c = self.refresh();
        if c.is_dropoff_open() {
            let _ = self.focus_tracking_input();
            return true;
        }

        if !can_open_dropoff_from_home(
            false,
            c.is_main_ship_visible,
            c.main_ship_window,
            c.is_shipping_screen_open(),
            self.has_open_modal_over_main_ship(),
        ) {
            return false;
        }

        let main = hwnd(c.main_ship_window);
        if unsafe { !IsWindowEnabled(main).as_bool() } {
            return false;
        }
        if c.main_dropoff_button != 0 {
            let btn = hwnd(c.main_dropoff_button);
            if unsafe { IsWindowEnabled(btn).as_bool() } {
                let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
                focus_dropoff_when_ready_async(c.process_id);
                return true;
            }
        }
        false
    }

    /// Keyboard / HUD (`F4` or "Carrier Menu") carrier dropdown opener for the active row in
    /// `TDBGrid`. (The 1-click mouse hook was intentionally removed.)
    pub fn trigger_carrier_dropdown(&self, cfg: &PostalMateConfig) -> Option<String> {
        if !self.current.is_dropoff_open() || self.current.grid == 0 {
            return None;
        }
        if !self.current.is_record_enabled() {
            return Some("Scan a package first to pick carrier".to_string());
        }
        if self.dropdown_busy.swap(true, Ordering::SeqCst) {
            return None;
        }

        let busy = Arc::clone(&self.dropdown_busy);
        let pid = self.current.process_id;
        let drop_raw = self.current.dropoff_window;
        let grid_raw = self.current.grid;
        let start_ratio = cfg.carrier_col_start;
        let end_ratio = cfg.carrier_col_end;

        thread::spawn(move || {
            let _guard = BusyReset(busy);
            let drop = hwnd(drop_raw);
            let grid = hwnd(grid_raw);
            if unsafe { !IsWindow(grid).as_bool() || !IsWindowEnabled(drop).as_bool() } {
                return;
            }
            let Some(grid_rect) = get_window_rect(grid) else {
                return;
            };
            if is_grid_popup_open(pid) {
                return;
            }

            let active_y = find_active_grid_row_rel_y(grid, grid_rect);
            let carrier_x = grid_rect.left
                + ((grid_rect.right - grid_rect.left) as f32 * ((start_ratio + end_ratio) * 0.5))
                    as i32;
            let carrier_y = grid_rect.top + active_y;

            let mut prev = POINT::default();
            let had_prev = unsafe { GetCursorPos(&mut prev).is_ok() };

            send_tagged_click(carrier_x, carrier_y);
            thread::sleep(Duration::from_millis(45));
            if !is_grid_popup_open(pid) {
                let mut inplace = find_grid_inplace_editor(grid);
                if inplace.0.is_null()
                    || !is_inplace_in_carrier_col(inplace, grid_rect, start_ratio, end_ratio)
                {
                    send_tagged_click(carrier_x, carrier_y);
                    thread::sleep(Duration::from_millis(45));
                    inplace = find_grid_inplace_editor(grid);
                }
                if !is_grid_popup_open(pid) {
                    send_tagged_alt_down();
                    thread::sleep(Duration::from_millis(45));
                }
                if !is_grid_popup_open(pid)
                    && !inplace.0.is_null()
                    && unsafe { IsWindowVisible(inplace).as_bool() }
                    && is_inplace_in_carrier_col(inplace, grid_rect, start_ratio, end_ratio)
                {
                    if let Some(ir) = get_window_rect(inplace) {
                        if ir.right - ir.left > 16 {
                            send_tagged_click(ir.right - 9, (ir.top + ir.bottom) / 2);
                        }
                    }
                }
            }

            if had_prev {
                let _ = unsafe { SetCursorPos(prev.x, prev.y) };
            }
        });

        Some("Carrier dropdown opened".to_string())
    }

    /// Watches for PostalMate's `TFormPMReceiptPrintConfirm` ("Receipt Options") dialog
    /// and unchecks `Emailed`, verifies `Printed == true && Emailed == false`, then clicks `OK`.
    pub fn check_and_handle_receipt_options(&mut self, cfg: &PostalMateConfig) -> Option<String> {
        if !cfg.auto_skip_email_receipt || self.current.process_id == 0 {
            return None;
        }
        let recently_in_dropoff = self.current.is_dropoff_open()
            || self
                .recent_dropoff_until
                .is_some_and(|until| Instant::now() < until);
        if !recently_in_dropoff {
            return None;
        }
        if self
            .allow_email_popup_until
            .is_some_and(|until| Instant::now() < until)
        {
            return None;
        }

        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if self.dismissed_dialogs.contains(&raw) {
                continue;
            }
            if get_class_name(h) == "TFormPMReceiptPrintConfirm" {
                self.dismissed_dialogs.insert(raw);
                thread::spawn(move || handle_receipt_options_dialog(raw));
                return Some("Receipt Options skipped -> Printing".to_string());
            }
        }
        None
    }

    /// Watches for PostalMate's two non-1Z UPS upload warnings over Drop-Off:
    /// 1. `TFormOnlineError` (`"Online Transaction Incomplete"`, e.g. `Error Code:58203 /
    ///    Invalid tracking number`) → clicks `OK` (only while `TFormDropOff` is open).
    /// 2. `#32770` `"Error"` TaskDialog (`"UPS Access Point™ upload failed..."`) → verifies
    ///    exact text via UI Automation before clicking `OK`.
    ///
    /// If `restore_qr_hub_hwnd` is non-null (QR Hub was open when the warning popped up),
    /// brings QR Hub cleanly back to the foreground once the warning finishes closing.
    pub fn check_and_handle_ups_ap_error(
        &mut self,
        cfg: &PostalMateConfig,
        restore_qr_hub_hwnd: HWND,
    ) -> Option<String> {
        if !cfg.auto_dismiss_ups_ap_error || self.current.process_id == 0 {
            return None;
        }
        let dropoff_open = self.current.is_dropoff_open();
        let recently_in_dropoff = dropoff_open
            || self
                .recent_dropoff_until
                .is_some_and(|until| Instant::now() < until);
        if !recently_in_dropoff {
            return None;
        }

        let drop_raw = self.current.dropoff_window;
        let restore_raw = restore_qr_hub_hwnd.0 as isize;

        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if self.dismissed_dialogs.contains(&raw) {
                continue;
            }
            if unsafe { !IsWindowEnabled(h).as_bool() } {
                continue;
            }
            let cls = get_class_name(h);

            // 1. TFormOnlineError ("Online Transaction Incomplete") strictly over Drop-Off
            if dropoff_open && cls == "TFormOnlineError" {
                let mut ok_btn = HWND(std::ptr::null_mut());
                for child in enum_child_windows(h) {
                    if unsafe { !IsWindowVisible(child).as_bool() } {
                        continue;
                    }
                    let c_cls = get_class_name(child);
                    if c_cls == "TBitBtn" || c_cls == "TButton" {
                        let txt = normalize_caption(&get_window_text_safe(child));
                        if txt.eq_ignore_ascii_case("OK") {
                            ok_btn = child;
                            break;
                        }
                    }
                }
                if !ok_btn.0.is_null() {
                    self.dismissed_dialogs.insert(raw);
                    let ok_raw = ok_btn.0 as isize;
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(30));
                        if click_task_dialog_button(hwnd(raw), hwnd(ok_raw)) {
                            restore_qr_hub_if_clear(drop_raw, restore_raw);
                        }
                    });
                    return Some("Dismissed Online Transaction Incomplete dialog".to_string());
                }
                continue;
            }

            // 2. #32770 "Error" TaskDialog ("UPS Access Point™ upload failed...")
            if cls != "#32770" {
                continue;
            }
            let title = normalize_caption(&get_window_text_safe(h));
            if !title.eq_ignore_ascii_case("Error") {
                continue;
            }

            let mut has_direct_ui = false;
            let mut ok_btn = HWND(std::ptr::null_mut());
            let mut other_btn = false;

            for child in enum_child_windows(h) {
                if unsafe { !IsWindowVisible(child).as_bool() } {
                    continue;
                }
                let c_cls = get_class_name(child);
                if c_cls == "DirectUIHWND" {
                    has_direct_ui = true;
                } else if c_cls == "Button" {
                    let txt = normalize_caption(&get_window_text_safe(child));
                    if txt.eq_ignore_ascii_case("OK") {
                        ok_btn = child;
                    } else {
                        other_btn = true;
                    }
                }
            }

            if has_direct_ui && !ok_btn.0.is_null() && !other_btn {
                // Mark as inspected so we never spawn duplicate UIA checks for the same HWND.
                self.dismissed_dialogs.insert(raw);
                let ok_raw = ok_btn.0 as isize;
                thread::spawn(move || {
                    handle_ups_ap_error_dialog(raw, ok_raw, drop_raw, restore_raw)
                });
                return Some("Checking UPS Access Point popup...".to_string());
            }
        }
        None
    }

    /// One-time check upon entering `TFormShipToFindMain`: if the
    /// `"Show only records for this customer"` checkbox is not already checked, checks it
    /// once so previous recipients for the selected customer appear immediately, while still
    /// allowing the user to uncheck it freely during the visit.
    pub fn check_and_handle_ship_to_filter(
        &mut self,
        cfg: &PostalMateConfig,
    ) -> Option<&'static str> {
        if !cfg.auto_check_ship_to_customer_only || self.current.process_id == 0 {
            self.ship_to_form_hwnd = 0;
            self.ship_to_entered_at = None;
            self.ship_to_checked_for_visit = false;
            return None;
        }

        let form_raw = self.current.ship_to_window;
        if form_raw == 0 {
            self.ship_to_form_hwnd = 0;
            self.ship_to_entered_at = None;
            self.ship_to_checked_for_visit = false;
            return None;
        }

        // Fresh page visit (window just became visible or recreated with a new HWND).
        if form_raw != self.ship_to_form_hwnd || self.ship_to_entered_at.is_none() {
            self.ship_to_form_hwnd = form_raw;
            self.ship_to_entered_at = Some(Instant::now());
            self.ship_to_checked_for_visit = false;
            return None;
        }

        if self.ship_to_checked_for_visit {
            return None;
        }

        // Wait ~180ms after page entry so PostalMate finishes its own FormShow auto-check logic
        // before we read the checkbox state (avoids toggling off an auto-checked box).
        if self
            .ship_to_entered_at
            .is_none_or(|t| t.elapsed() < Duration::from_millis(180))
        {
            return None;
        }

        let form = hwnd(form_raw);
        if unsafe {
            !IsWindow(form).as_bool()
                || !IsWindowVisible(form).as_bool()
                || !IsWindowEnabled(form).as_bool()
                || IsHungAppWindow(form).as_bool()
        } {
            return None;
        }

        let chk = find_ship_to_customer_only_checkbox(form);
        if chk.0.is_null() {
            return None;
        }
        if unsafe { !IsWindowEnabled(chk).as_bool() } {
            return None;
        }

        // Mark this visit handled regardless of whether we had to click it, so the user can
        // uncheck it freely without Postal Pro ever re-checking it on the same visit.
        self.ship_to_checked_for_visit = true;

        if is_checkbox_checked_safe(chk) {
            return Some("ship_to: already checked");
        }

        let prev_focus = get_focused_child_in_window(form);
        let prev_was_edit = !prev_focus.0.is_null() && get_class_name(prev_focus) == "TEdit";

        let _ = unsafe { PostMessageW(chk, BM_CLICK, WPARAM(0), LPARAM(0)) };

        if prev_was_edit {
            let prev_raw = prev_focus.0 as isize;
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(60));
                let f = hwnd(form_raw);
                let e = hwnd(prev_raw);
                if unsafe {
                    IsWindow(f).as_bool()
                        && IsWindowVisible(f).as_bool()
                        && IsWindowEnabled(f).as_bool()
                        && IsWindow(e).as_bool()
                } {
                    focus_control(f, e);
                }
            });
        }

        Some("ship_to: auto-checked 'Show only records for this customer'")
    }
}

struct BusyReset(Arc<AtomicBool>);
impl Drop for BusyReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Reads the TaskDialog (`DirectUIHWND`) body text via Windows UI Automation and clicks
/// `OK` **only** if it is PostalMate's `"UPS Access Point™ upload failed"` notice.
fn handle_ups_ap_error_dialog(dlg_raw: isize, ok_raw: isize, drop_raw: isize, restore_raw: isize) {
    thread::sleep(Duration::from_millis(25));
    let dlg = hwnd(dlg_raw);
    let ok_btn = hwnd(ok_raw);
    if unsafe { !IsWindow(dlg).as_bool() || !IsWindowVisible(dlg).as_bool() } {
        return;
    }

    let Some(body_text) = read_dialog_uia_text(dlg) else {
        return;
    };
    if is_ups_access_point_upload_error(&body_text) && click_task_dialog_button(dlg, ok_btn) {
        restore_qr_hub_if_clear(drop_raw, restore_raw);
    }
}

/// After dismissing a Drop-Off warning modal, waits briefly to make sure no immediate
/// follow-up modal is open over `TFormDropOff`, then brings QR Hub back to the foreground.
fn restore_qr_hub_if_clear(drop_raw: isize, restore_raw: isize) {
    if restore_raw == 0 {
        return;
    }
    thread::sleep(Duration::from_millis(90));
    let drop = hwnd(drop_raw);
    if !drop.0.is_null() && unsafe { IsWindow(drop).as_bool() && !IsWindowEnabled(drop).as_bool() }
    {
        // Another modal (e.g. UPS Access Point error right after OnlineError) is still open;
        // that handler will restore QR Hub once it finishes dismissing.
        return;
    }
    let app = hwnd(restore_raw);
    if unsafe { IsWindow(app).as_bool() } {
        show_window_and_focus(app);
    }
}

fn is_ups_access_point_upload_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("ups access point") && lower.contains("upload failed")
}

fn read_dialog_uia_text(dlg: HWND) -> Option<String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = hr.is_ok();
        struct ComUninit(bool);
        impl Drop for ComUninit {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _guard = ComUninit(should_uninit);

        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = uia.ElementFromHandle(dlg).ok()?;
        let cond = uia.CreateTrueCondition().ok()?;
        let elements = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let count = elements.Length().ok()?;

        let mut combined = String::new();
        for i in 0..count.min(32) {
            if let Ok(el) = elements.GetElement(i) {
                if let Ok(name) = el.CurrentName() {
                    let s = name.to_string();
                    if !s.trim().is_empty() {
                        if !combined.is_empty() {
                            combined.push(' ');
                        }
                        combined.push_str(s.trim());
                    }
                }
            }
        }
        if combined.is_empty() {
            None
        } else {
            Some(combined)
        }
    }
}

fn handle_receipt_options_dialog(dlg_raw: isize) {
    thread::sleep(Duration::from_millis(25));
    let dlg = hwnd(dlg_raw);
    if unsafe { !IsWindow(dlg).as_bool() || !IsWindowVisible(dlg).as_bool() } {
        return;
    }

    let mut printed_chk = HWND(std::ptr::null_mut());
    let mut emailed_chk = HWND(std::ptr::null_mut());
    let mut ok_btn = HWND(std::ptr::null_mut());

    for child in enum_child_windows(dlg) {
        if unsafe { !IsWindowVisible(child).as_bool() } {
            continue;
        }
        let cls = get_class_name(child);
        let txt = normalize_caption(&get_window_text_safe(child));
        if cls == "TSSCheckBox" || cls == "TCheckBox" {
            if txt.eq_ignore_ascii_case("Printed") {
                printed_chk = child;
            } else if txt.eq_ignore_ascii_case("Emailed") {
                emailed_chk = child;
            }
        } else if (cls == "TBitBtn" || cls == "TButton") && txt.eq_ignore_ascii_case("OK") {
            ok_btn = child;
        }
    }

    if printed_chk.0.is_null() || emailed_chk.0.is_null() || ok_btn.0.is_null() {
        return;
    }

    let mut printed_checked = is_tss_checkbox_checked(printed_chk);
    let mut emailed_checked = is_tss_checkbox_checked(emailed_chk);

    if emailed_checked {
        toggle_tss_checkbox(emailed_chk);
        thread::sleep(Duration::from_millis(35));
        emailed_checked = is_tss_checkbox_checked(emailed_chk);
        if emailed_checked {
            click_control_left_tagged(emailed_chk);
            thread::sleep(Duration::from_millis(45));
            emailed_checked = is_tss_checkbox_checked(emailed_chk);
        }
    }

    if !printed_checked {
        toggle_tss_checkbox(printed_chk);
        thread::sleep(Duration::from_millis(35));
        printed_checked = is_tss_checkbox_checked(printed_chk);
        if !printed_checked {
            click_control_left_tagged(printed_chk);
            thread::sleep(Duration::from_millis(45));
            printed_checked = is_tss_checkbox_checked(printed_chk);
        }
    }

    // Hard verification gate: ONLY click OK when Printed=true AND Emailed=false.
    if printed_checked && !emailed_checked {
        let _ = unsafe { PostMessageW(ok_btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
    }
}

/// Captures a window's pixels as top-down BGRA via `PrintWindow` + `GetDIBits`.
fn capture_window_bgra(target: HWND, width: i32, height: i32) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(HWND(std::ptr::null_mut()));
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
            return None;
        }
        let bmp = CreateCompatibleBitmap(screen_dc, width, height);
        if bmp.0.is_null() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
            return None;
        }
        let old = SelectObject(mem_dc, bmp);
        let _ = PrintWindow(target, mem_dc, PRINT_WINDOW_FLAGS(0));

        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..zeroed()
        };

        let mut buf = vec![0u8; (width * height * 4) as usize];
        let lines = GetDIBits(
            mem_dc,
            bmp,
            0,
            height as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);

        if lines > 0 {
            Some(buf)
        } else {
            None
        }
    }
}

fn is_tss_checkbox_checked(chk: HWND) -> bool {
    if chk.0.is_null() || unsafe { !IsWindow(chk).as_bool() } {
        return false;
    }
    if get_class_name(chk) == "TCheckBox" {
        return is_checkbox_checked_safe(chk);
    }
    let Some(r) = get_window_rect(chk) else {
        return false;
    };
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w < 20 || h < 16 {
        return false;
    }
    let Some(bgra) = capture_window_bgra(chk, w, h) else {
        return false;
    };
    let max_x = (w - 1).min(27);
    let max_y = (h - 3).min(29);
    let mut dark = 0u32;
    for y in 4..max_y {
        for x in 4..max_x {
            let idx = ((y * w + x) * 4) as usize;
            let b = bgra[idx] as u32;
            let g = bgra[idx + 1] as u32;
            let r_ch = bgra[idx + 2] as u32;
            let lum = (299 * r_ch + 587 * g + 114 * b) / 1000;
            if lum < 100 {
                dark += 1;
            }
        }
    }
    dark >= 20
}

fn find_active_grid_row_rel_y(grid: HWND, grid_rect: RECT) -> i32 {
    const FALLBACK_ROW1_Y: i32 = 43;
    let w = grid_rect.right - grid_rect.left;
    let h = grid_rect.bottom - grid_rect.top;
    if w < 40 || h < 50 {
        return FALLBACK_ROW1_Y;
    }
    let Some(bgra) = capture_window_bgra(grid, w, h) else {
        return FALLBACK_ROW1_Y;
    };
    let max_y = (h - 4).min(340);
    let mut best_y = -1;
    let mut best_dark = 0u32;
    for y in 32..max_y {
        let mut dark = 0u32;
        for x in 3..33.min(w) {
            let idx = ((y * w + x) * 4) as usize;
            let b = bgra[idx] as u32;
            let g = bgra[idx + 1] as u32;
            let r_ch = bgra[idx + 2] as u32;
            let lum = (299 * r_ch + 587 * g + 114 * b) / 1000;
            if lum < 100 {
                dark += 1;
            }
        }
        if dark > best_dark {
            best_dark = dark;
            best_y = y;
        }
    }
    if best_dark >= 6 && best_y >= 34 {
        best_y
    } else {
        FALLBACK_ROW1_Y
    }
}

fn toggle_tss_checkbox(chk: HWND) {
    let lp = LPARAM((16 << 16) | 14);
    let _ = unsafe { PostMessageW(chk, WM_LBUTTONDOWN, WPARAM(MK_LBUTTON), lp) };
    let _ = unsafe { PostMessageW(chk, WM_LBUTTONUP, WPARAM(0), lp) };
}

fn click_control_left_tagged(target: HWND) {
    let Some(r) = get_window_rect(target) else {
        return;
    };
    let mut prev = POINT::default();
    let had_prev = unsafe { GetCursorPos(&mut prev).is_ok() };
    send_tagged_click(r.left + 14, (r.top + r.bottom) / 2);
    if had_prev {
        let _ = unsafe { SetCursorPos(prev.x, prev.y) };
    }
}

pub fn set_edit_text(edit: HWND, text: &str) {
    let wide = to_wide_null(text);
    unsafe {
        let mut _res = 0usize;
        let _ = SendMessageTimeoutW(
            edit,
            WM_SETTEXT,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            150,
            Some(&mut _res),
        );
        // Notify parent TGroupBox/form via EN_CHANGE in case Delphi listens to OnChange.
        if let Ok(parent) = GetParent(edit) {
            if !parent.0.is_null() {
                let ctrl_id = GetDlgCtrlID(edit) as usize;
                let wp = (EN_CHANGE << 16) | (ctrl_id & 0xFFFF);
                let _ = PostMessageW(parent, WM_COMMAND, WPARAM(wp), LPARAM(edit.0 as isize));
            }
        }
    }
}

/// Ensures the Postal Pro window has `WS_EX_TOOLWINDOW` and NOT `WS_EX_APPWINDOW` so it
/// never appears in the Windows taskbar or the Alt+Tab task switcher.
pub fn apply_ephemeral_tool_window_style(target: HWND) {
    if target.0.is_null() || unsafe { !IsWindow(target).as_bool() } {
        return;
    }
    unsafe {
        let ex = GetWindowLongW(target, GWL_EXSTYLE) as u32;
        let desired = (ex | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        if desired != ex {
            let _ = SetWindowLongW(target, GWL_EXSTYLE, desired as i32);
            let _ = SetWindowPos(
                target,
                HWND(std::ptr::null_mut()),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

pub fn show_window_and_focus(target: HWND) {
    if target.0.is_null() || unsafe { !IsWindow(target).as_bool() } {
        return;
    }
    apply_ephemeral_tool_window_style(target);
    // If the window was initialized off-screen to avoid startup flicker, center it cleanly
    // inside the primary monitor's work area before showing it.
    if let Some(r) = get_window_rect(target) {
        if r.left < -5000 || r.top < -5000 {
            let mut work = RECT::default();
            let got_work = unsafe {
                SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    Some((&mut work as *mut RECT).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
            };
            if got_work {
                let w = (r.right - r.left).max(460);
                let h = (r.bottom - r.top).max(600);
                let cx = work.left + ((work.right - work.left) - w) / 2;
                let cy = work.top + ((work.bottom - work.top) - h) / 2;
                unsafe {
                    let _ = SetWindowPos(
                        target,
                        HWND(std::ptr::null_mut()),
                        cx,
                        cy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }
    unsafe {
        if !IsWindowVisible(target).as_bool() {
            let _ = ShowWindow(target, SW_SHOW);
        }
    }
    bring_window_to_front(target);
}

pub fn hide_window(target: HWND) {
    if target.0.is_null() || unsafe { !IsWindow(target).as_bool() } {
        return;
    }
    unsafe {
        let _ = ShowWindow(target, SW_HIDE);
    }
}

fn focus_dropoff_when_ready_async(pm_pid: u32) {
    if pm_pid == 0 {
        return;
    }
    thread::spawn(move || {
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(50));
            for h in enum_process_top_windows(pm_pid, true) {
                if get_class_name(h) == "TFormDropOff" && unsafe { IsWindowEnabled(h).as_bool() } {
                    let mut tmp = DropOffControls {
                        process_id: pm_pid,
                        dropoff_window: h.0 as isize,
                        ..Default::default()
                    };
                    populate_dropoff_children(&mut tmp);
                    if tmp.tracking_edit != 0 {
                        focus_control(h, hwnd(tmp.tracking_edit));
                    }
                    return;
                }
            }
        }
    });
}

pub fn bring_window_to_front(target: HWND) {
    if target.0.is_null() || unsafe { !IsWindow(target).as_bool() } {
        return;
    }
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let fg_thread = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_thread = GetWindowThreadProcessId(target, None);
        let cur_thread = GetCurrentThreadId();
        let attach_fg = fg_thread != 0 && fg_thread != cur_thread;
        let attach_target = target_thread != 0 && target_thread != cur_thread;
        if attach_fg {
            let _ = AttachThreadInput(cur_thread, fg_thread, true);
        }
        if attach_target {
            let _ = AttachThreadInput(cur_thread, target_thread, true);
        }
        let _ = SetForegroundWindow(target);
        if attach_target {
            let _ = AttachThreadInput(cur_thread, target_thread, false);
        }
        if attach_fg {
            let _ = AttachThreadInput(cur_thread, fg_thread, false);
        }
    }
}

pub fn focus_control(target_window: HWND, control: HWND) {
    if control.0.is_null() || unsafe { !IsWindow(control).as_bool() } {
        return;
    }
    unsafe {
        let target_thread = GetWindowThreadProcessId(target_window, None);
        let cur_thread = GetCurrentThreadId();
        let attached = target_thread != 0 && target_thread != cur_thread;
        if attached {
            let _ = AttachThreadInput(cur_thread, target_thread, true);
        }
        let _ = SetForegroundWindow(target_window);
        let _ = SetFocus(control);
        if attached {
            let _ = AttachThreadInput(cur_thread, target_thread, false);
        }
    }
}

pub fn find_window_by_title(title: &str) -> Option<HWND> {
    let cur_pid = std::process::id();
    enum_process_top_windows(cur_pid, false)
        .into_iter()
        .find(|&h| get_window_text_local(h).trim() == title)
}

fn find_all_postalmate_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("PM_Win.exe") {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

/// Among all running `PM_Win.exe` PIDs, selects the one that owns a live PostalMate
/// `TForm*` window (preferring `TFormDropOff`, then `TFormMainShip`, then any visible
/// `TForm*` with a menu), falling back to the last PID if still starting up.
fn select_active_postalmate_pid(pids: &[u32]) -> u32 {
    if pids.len() == 1 {
        return pids[0];
    }
    let mut best_pid = *pids.last().unwrap_or(&0);
    let mut best_score = 0u8;

    for &pid in pids {
        for h in enum_process_top_windows(pid, false) {
            if unsafe { IsHungAppWindow(h).as_bool() } {
                continue;
            }
            let cls = get_class_name(h);
            let score = if cls == "TFormDropOff" && unsafe { IsWindowVisible(h).as_bool() } {
                4
            } else if cls == "TFormMainShip" {
                3
            } else if unsafe { IsWindowVisible(h).as_bool() }
                && cls.starts_with("TForm")
                && !is_ignored_auxiliary_class(&cls)
                && unsafe { !GetMenu(h).0.is_null() }
            {
                2
            } else if cls.starts_with("TForm") && unsafe { IsWindowVisible(h).as_bool() } {
                1
            } else {
                0
            };
            if score > best_score {
                best_score = score;
                best_pid = pid;
            }
        }
    }
    best_pid
}

fn find_ship_to_customer_only_checkbox(ship_to_form: HWND) -> HWND {
    for h in enum_child_windows(ship_to_form) {
        if unsafe { !IsWindowVisible(h).as_bool() } {
            continue;
        }
        if get_class_name(h) == "TCheckBox" {
            let txt = normalize_caption(&get_window_text_safe(h)).to_ascii_lowercase();
            if txt.contains("show only records for this customer") {
                return h;
            }
        }
    }
    HWND(std::ptr::null_mut())
}

fn populate_main_ship_children(c: &mut DropOffControls) {
    for h in enum_child_windows(hwnd(c.main_ship_window)) {
        if unsafe { !IsWindowVisible(h).as_bool() } {
            continue;
        }
        let cls = get_class_name(h);
        if cls == "TPageControl" && c.main_page_control == 0 {
            c.main_page_control = h.0 as isize;
        } else if cls == "TBitBtn" {
            let txt = normalize_caption(&get_window_text_safe(h)).to_ascii_lowercase();
            if c.main_dropoff_button == 0 && txt.contains("drop-off") {
                c.main_dropoff_button = h.0 as isize;
            } else if c.main_ship_footer_panel == 0 && (txt == "p.o.s." || txt == "help") {
                if let Ok(parent) = unsafe { GetParent(h) } {
                    if !parent.0.is_null() && get_class_name(parent) == "TPanel" {
                        c.main_ship_footer_panel = parent.0 as isize;
                    }
                }
            }
        } else if cls == "TTabSheet" {
            let txt = normalize_caption(&get_window_text_safe(h));
            if txt.eq_ignore_ascii_case("Other Activities") {
                c.main_other_activities_tab = h.0 as isize;
            }
        }
    }
}

/// Discovers the bottom footer panel (and leftmost visible button inside it) plus top
/// scale header panel on an active non-Home PostalMate screen so the update banner docks
/// cleanly in open space without covering buttons or tables.
fn populate_active_ship_chrome(c: &mut DropOffControls) {
    let form = hwnd(c.active_ship_window);
    let mut footer_panel: isize = 0;
    let mut header_panel: isize = 0;

    for h in enum_child_windows(form) {
        if unsafe { !IsWindowVisible(h).as_bool() } {
            continue;
        }
        let cls = get_class_name(h);
        if footer_panel == 0 && cls == "TBitBtn" {
            let txt = normalize_caption(&get_window_text_safe(h)).to_ascii_lowercase();
            if matches!(txt.as_str(), "help" | "cancel" | "next" | "back" | "close") {
                if let Ok(parent) = unsafe { GetParent(h) } {
                    if !parent.0.is_null() && get_class_name(parent) == "TPanel" {
                        footer_panel = parent.0 as isize;
                    }
                }
            }
        } else if header_panel == 0 && cls == "TPCSScaleDisplay" {
            if let Ok(parent) = unsafe { GetParent(h) } {
                if !parent.0.is_null() && get_class_name(parent) == "TPanel" {
                    header_panel = parent.0 as isize;
                }
            }
        }
    }

    c.active_ship_footer_panel = footer_panel;
    c.active_ship_header_panel = header_panel;

    if footer_panel != 0 {
        let fp = hwnd(footer_panel);
        let mut min_btn_left = i32::MAX;
        for ch in enum_child_windows(fp) {
            if unsafe { !IsWindowVisible(ch).as_bool() } {
                continue;
            }
            if get_class_name(ch) == "TBitBtn" {
                if let Some(r) = get_window_rect(ch) {
                    if r.left < min_btn_left {
                        min_btn_left = r.left;
                    }
                }
            }
        }
        if min_btn_left != i32::MAX {
            c.active_ship_footer_left_btn_x = min_btn_left;
        }
    }
}

fn populate_dropoff_children(c: &mut DropOffControls) {
    for h in enum_child_windows(hwnd(c.dropoff_window)) {
        let cls = get_class_name(h);
        match cls.as_str() {
            "TBitBtn" => {
                let txt = normalize_caption(&get_window_text_safe(h));
                let parent = unsafe { GetParent(h).unwrap_or(HWND(std::ptr::null_mut())) };
                if txt.eq_ignore_ascii_case("Record") {
                    c.record_button = h.0 as isize;
                    c.footer_panel = parent.0 as isize;
                } else if txt.eq_ignore_ascii_case("Close") {
                    c.close_button = h.0 as isize;
                } else if txt.eq_ignore_ascii_case("Delete") {
                    c.delete_button = h.0 as isize;
                } else if txt.eq_ignore_ascii_case("OK") {
                    c.ok_button = h.0 as isize;
                } else {
                    let lower = txt.to_ascii_lowercase();
                    if lower.contains("print qr") || lower.contains("qr code") {
                        c.qr_button = h.0 as isize;
                    }
                }
            }
            "TCheckBox" => {
                let txt = normalize_caption(&get_window_text_safe(h));
                if txt.to_ascii_lowercase().contains("no receipt") {
                    c.no_receipts_checkbox = h.0 as isize;
                }
            }
            "TDBGrid" => {
                c.grid = h.0 as isize;
            }
            "TEdit" if unsafe { IsWindowVisible(h).as_bool() } => {
                let parent = unsafe { GetParent(h).unwrap_or(HWND(std::ptr::null_mut())) };
                let parent_txt = normalize_caption(&get_window_text_safe(parent));
                let pl = parent_txt.to_ascii_lowercase();
                if pl.contains("tracking") || pl.contains("scan") {
                    c.tracking_edit = h.0 as isize;
                }
            }
            _ => {}
        }
    }
}

/// Preserves previously discovered `TFormDropOff` child handles across transient ticks
/// where `PM_Win.exe` is busy (>50ms) validating a barcode and `SendMessageTimeoutW` times
/// out reading child captions/parent titles.
fn preserve_live_dropoff_children(dst: &mut DropOffControls, prev: &DropOffControls) {
    let keep = |dst_slot: &mut isize, prev_val: isize| {
        if *dst_slot == 0 && prev_val != 0 && unsafe { IsWindow(hwnd(prev_val)).as_bool() } {
            *dst_slot = prev_val;
        }
    };
    keep(&mut dst.tracking_edit, prev.tracking_edit);
    keep(&mut dst.ok_button, prev.ok_button);
    keep(&mut dst.qr_button, prev.qr_button);
    keep(&mut dst.grid, prev.grid);
    keep(&mut dst.delete_button, prev.delete_button);
    keep(&mut dst.no_receipts_checkbox, prev.no_receipts_checkbox);
    keep(&mut dst.record_button, prev.record_button);
    keep(&mut dst.close_button, prev.close_button);
    keep(&mut dst.footer_panel, prev.footer_panel);
}

fn get_focused_child_in_window(win: HWND) -> HWND {
    unsafe {
        let tid = GetWindowThreadProcessId(win, None);
        if tid == 0 {
            return HWND(std::ptr::null_mut());
        }
        let mut info: GUITHREADINFO = zeroed();
        info.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(tid, &mut info).is_ok() {
            info.hwndFocus
        } else {
            HWND(std::ptr::null_mut())
        }
    }
}

fn find_grid_inplace_editor(grid: HWND) -> HWND {
    for h in enum_child_windows(grid) {
        if unsafe { !IsWindowVisible(h).as_bool() } {
            continue;
        }
        let cls = get_class_name(h).to_ascii_lowercase();
        if cls.contains("inplace") || cls.contains("edit") || cls.contains("combo") {
            return h;
        }
    }
    HWND(std::ptr::null_mut())
}

fn is_inplace_in_carrier_col(inplace: HWND, grid_rect: RECT, start_r: f32, end_r: f32) -> bool {
    let Some(ir) = get_window_rect(inplace) else {
        return false;
    };
    let cx = (ir.left + ir.right) / 2;
    let w = (grid_rect.right - grid_rect.left) as f32;
    let min_x = grid_rect.left + (w * (start_r - 0.04)) as i32;
    let max_x = grid_rect.left + (w * (end_r + 0.04)) as i32;
    cx >= min_x && cx <= max_x
}

pub fn is_grid_popup_open(pm_pid: u32) -> bool {
    if pm_pid == 0 {
        return false;
    }
    for h in enum_process_top_windows(pm_pid, true) {
        let cls = get_class_name(h).to_ascii_lowercase();
        if cls.contains("popupdatalist")
            || cls.contains("popuplist")
            || cls.contains("lookuplistbox")
            || cls == "combolbox"
            || cls.contains("dropdown")
        {
            return true;
        }
    }
    false
}

fn is_non_modal_overlay_window(h: HWND) -> bool {
    let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
    (ex & WS_EX_TRANSPARENT.0) != 0 || (ex & WS_EX_NOACTIVATE.0) != 0
}

fn is_ignored_auxiliary_class(cls: &str) -> bool {
    if cls.is_empty() {
        return true;
    }
    let lower = cls.to_ascii_lowercase();
    matches!(
        cls,
        "TApplication"
            | "TFormMainShip"
            | "TFormDropOff"
            | "TFrmWaitDialog"
            | "TFormDropOffQRCode"
            | "TPUtilWindow"
            | "TFMAppClass"
            | "Shell Embedding"
            | "SysShadow"
            | "tooltips_class32"
            | "#32768"
            | "IME"
            | "MSCTFIME UI"
            | "ComboLBox"
            | "GDI+ Hook Window Class"
    ) || lower.starts_with("chrome_")
        || lower.starts_with("base_power")
        || lower.contains("popup")
        || lower.contains("lookuplistbox")
        || lower.contains("hint")
        || lower.contains("tooltip")
        || lower.contains("shadow")
}

fn send_tagged_click(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
    thread::sleep(Duration::from_millis(10));
    unsafe {
        let down = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_LEFTDOWN,
                    dwExtraInfo: SYNTHETIC_TAG,
                    ..zeroed()
                },
            },
        }];
        SendInput(&down, size_of::<INPUT>() as i32);
    }
    thread::sleep(Duration::from_millis(18));
    unsafe {
        let up = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_LEFTUP,
                    dwExtraInfo: SYNTHETIC_TAG,
                    ..zeroed()
                },
            },
        }];
        SendInput(&up, size_of::<INPUT>() as i32);
    }
}

fn send_tagged_key(vk: VIRTUAL_KEY) {
    unsafe {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwFlags: KEYEVENTF_KEYUP,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
        ];
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn log_bridge(msg: &str) {
    if let Some(dir) = crate::config::config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("postalpro.log"))
        {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }
}

/// Executes the full tracking injection + optional UPS carrier switch + QR Hub focus return.
/// Designed to run off the `WH_KEYBOARD_LL` hook thread so low-level keyboard hooks never stall.
pub fn execute_inject_tracking(
    c: DropOffControls,
    text: &str,
    set_carrier_ups: bool,
    stay_in_qr_hub: bool,
    app_hwnd_raw: isize,
    cfg: &PostalMateConfig,
) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Empty tracking/RMA string".to_string());
    }

    let drop_hwnd = hwnd(c.dropoff_window);
    let edit_hwnd = hwnd(c.tracking_edit);
    let ok_hwnd = hwnd(c.ok_button);
    let app_hwnd = hwnd(app_hwnd_raw);

    let want_ups = set_carrier_ups && cfg.auto_set_ups_carrier && c.grid != 0;

    // If we are about to interact with TDBGrid (UPS carrier switch), temporarily hide QR Hub
    // BEFORE clicking OK so PostalMate is already foreground and unoccluded throughout.
    if want_ups
        && !app_hwnd.0.is_null()
        && unsafe { IsWindow(app_hwnd).as_bool() && IsWindowVisible(app_hwnd).as_bool() }
    {
        hide_window(app_hwnd);
        thread::sleep(Duration::from_millis(30));
    }
    if want_ups {
        unsafe {
            let _ = AllowSetForegroundWindow(c.process_id);
            let _ = BringWindowToTop(drop_hwnd);
        }
        bring_window_to_front(drop_hwnd);
        thread::sleep(Duration::from_millis(35));
    }

    set_edit_text(edit_hwnd, trimmed);
    thread::sleep(Duration::from_millis(25));
    let _ = unsafe { PostMessageW(ok_hwnd, BM_CLICK, WPARAM(0), LPARAM(0)) };

    // Wait up to 1.5s for PostalMate to ingest the entry into TDBGrid (TrackingEdit clears
    // AND Record enables). First row on a fresh Drop-Off screen can take 500-900ms!
    let wait_start = Instant::now();
    let mut retried_ok = false;
    for _ in 0..60 {
        thread::sleep(Duration::from_millis(25));
        if unsafe { !IsWindowEnabled(drop_hwnd).as_bool() } {
            break;
        }
        let edit_empty = get_window_text_safe(edit_hwnd).trim().is_empty();
        let rec_en = c.is_record_enabled();
        if edit_empty && rec_en {
            break;
        }
        if !retried_ok && !edit_empty && wait_start.elapsed() >= Duration::from_millis(250) {
            retried_ok = true;
            bring_window_to_front(drop_hwnd);
            let _ = unsafe { PostMessageW(ok_hwnd, BM_CLICK, WPARAM(0), LPARAM(0)) };
        }
    }
    let edit_empty = get_window_text_safe(edit_hwnd).trim().is_empty();
    let rec_en = c.is_record_enabled();
    let drop_en = unsafe { IsWindowEnabled(drop_hwnd).as_bool() };
    log_bridge(&format!(
        "inject_wait: ms={} edit_empty={} record_en={} drop_en={} want_ups={}",
        wait_start.elapsed().as_millis(),
        edit_empty,
        rec_en,
        drop_en,
        want_ups
    ));

    if !edit_empty && drop_en {
        return Err(format!(
            "PostalMate did not accept tracking number {trimmed}"
        ));
    }

    // Let Delphi finish painting the new row & active-row triangle in TDBGrid.
    thread::sleep(Duration::from_millis(90));

    let mut ups_note = "";
    if want_ups && unsafe { IsWindowEnabled(drop_hwnd).as_bool() } && c.is_record_enabled() {
        let grid_hwnd = hwnd(c.grid);
        if set_active_row_carrier_to_ups(
            c.process_id,
            drop_hwnd,
            grid_hwnd,
            edit_hwnd,
            app_hwnd,
            cfg.carrier_col_start,
            cfg.carrier_col_end,
        ) {
            ups_note = " (Carrier: UPS)";
        }
    }

    if stay_in_qr_hub && !app_hwnd.0.is_null() && unsafe { IsWindow(app_hwnd).as_bool() } {
        // Return focus straight back to QR Hub so staff can scan the next QR uninterrupted.
        thread::sleep(Duration::from_millis(60));
        show_window_and_focus(app_hwnd);
    } else if !stay_in_qr_hub {
        thread::sleep(Duration::from_millis(90));
        if unsafe { IsWindow(drop_hwnd).as_bool() && IsWindowEnabled(drop_hwnd).as_bool() } {
            focus_control(drop_hwnd, edit_hwnd);
        }
    }

    Ok(format!(
        "Injected {trimmed} into PostalMate Drop-Off{ups_note}"
    ))
}

/// Switches the active row's Carrier cell in PostalMate's Drop-Off `TDBGrid` from
/// `Auto-Detect` to `UPS` by opening `TPopupDataList` and clicking the `UPS` row directly
/// below the highlighted `Auto-detect` row, then automatically clicks `&Yes` on
/// PostalMate's `#32770` `"Confirm"` TaskDialog.
fn set_active_row_carrier_to_ups(
    pm_pid: u32,
    drop_hwnd: HWND,
    grid_hwnd: HWND,
    tracking_edit_hwnd: HWND,
    app_hwnd: HWND,
    start_ratio: f32,
    end_ratio: f32,
) -> bool {
    let Some(grid_rect) = get_window_rect(grid_hwnd) else {
        log_bridge("auto_ups: failed to get grid_rect");
        return false;
    };
    let grid_w = grid_rect.right - grid_rect.left;
    if grid_w < 100 {
        log_bridge("auto_ups: grid_rect too small");
        return false;
    }

    let mut prev_cursor = POINT::default();
    let had_prev = unsafe { GetCursorPos(&mut prev_cursor).is_ok() };

    // Ensure QR Hub is hidden and TFormDropOff + TDBGrid have foreground/keyboard focus.
    if !app_hwnd.0.is_null()
        && unsafe { IsWindow(app_hwnd).as_bool() && IsWindowVisible(app_hwnd).as_bool() }
    {
        hide_window(app_hwnd);
        thread::sleep(Duration::from_millis(35));
    }

    unsafe {
        let _ = AllowSetForegroundWindow(pm_pid);
        let _ = BringWindowToTop(drop_hwnd);
    }
    focus_control(drop_hwnd, grid_hwnd);
    thread::sleep(Duration::from_millis(50));

    let active_y = find_active_grid_row_rel_y(grid_hwnd, grid_rect);
    let carrier_x = grid_rect.left + (grid_w as f32 * ((start_ratio + end_ratio) * 0.5)) as i32;
    let carrier_y = grid_rect.top + active_y;
    let direct_arrow_x = grid_rect.left + (grid_w as f32 * (end_ratio - 0.014)) as i32;

    // Verify the point is actually over PostalMate (not occluded by another window).
    let hit_hwnd = unsafe {
        WindowFromPoint(POINT {
            x: carrier_x,
            y: carrier_y,
        })
    };
    let mut hit_pid = 0u32;
    if !hit_hwnd.0.is_null() {
        unsafe {
            GetWindowThreadProcessId(hit_hwnd, Some(&mut hit_pid));
        }
    }
    if hit_pid != pm_pid {
        log_bridge(&format!(
            "auto_ups: carrier point ({carrier_x},{carrier_y}) occluded by pid={hit_pid} (expected {pm_pid})"
        ));
    }

    let wait_for_popup = |max_ms: u64| -> HWND {
        let deadline = Instant::now() + Duration::from_millis(max_ms);
        loop {
            let h = find_visible_grid_popup(pm_pid);
            if !h.0.is_null() {
                return h;
            }
            if Instant::now() >= deadline {
                return HWND(std::ptr::null_mut());
            }
            thread::sleep(Duration::from_millis(25));
        }
    };

    let wait_for_inplace_or_popup = |max_ms: u64| -> (HWND, HWND) {
        let deadline = Instant::now() + Duration::from_millis(max_ms);
        loop {
            let p = find_visible_grid_popup(pm_pid);
            if !p.0.is_null() {
                return (HWND(std::ptr::null_mut()), p);
            }
            let h = find_grid_inplace_editor(grid_hwnd);
            if !h.0.is_null() && is_inplace_in_carrier_col(h, grid_rect, start_ratio, end_ratio) {
                return (h, HWND(std::ptr::null_mut()));
            }
            if Instant::now() >= deadline {
                return (HWND(std::ptr::null_mut()), HWND(std::ptr::null_mut()));
            }
            thread::sleep(Duration::from_millis(25));
        }
    };

    let click_inplace_arrow = |inplace: HWND| -> HWND {
        if let Some(ir) = get_window_rect(inplace) {
            if ir.right - ir.left > 16 {
                send_tagged_click(ir.right - 9, (ir.top + ir.bottom) / 2);
                return wait_for_popup(350);
            }
        }
        HWND(std::ptr::null_mut())
    };

    // Stage 1: Click Carrier cell center to select the Carrier column (or enter edit mode).
    send_tagged_click(carrier_x, carrier_y);
    let (mut inplace, mut popup) = wait_for_inplace_or_popup(250);

    // Stage 2: If inplace editor appeared, click its dropdown arrow.
    if popup.0.is_null() && !inplace.0.is_null() {
        popup = click_inplace_arrow(inplace);
    }

    // Stage 3: Click Carrier cell a second time (offset +12px to avoid WM_LBUTTONDBLCLK)
    // because Delphi TDBGrid requires a 2nd click when moving from Col 0 -> Col 1 on a fresh grid.
    if popup.0.is_null() {
        send_tagged_click(carrier_x + 12, carrier_y);
        let (inp2, pop2) = wait_for_inplace_or_popup(300);
        if !pop2.0.is_null() {
            popup = pop2;
        } else if !inp2.0.is_null() {
            inplace = inp2;
            popup = click_inplace_arrow(inplace);
        }
    }

    // Stage 4: Click the Carrier column's right-edge dropdown arrow directly (~x=815).
    if popup.0.is_null() {
        send_tagged_click(direct_arrow_x, carrier_y);
        popup = wait_for_popup(350);
    }

    // Stage 5: Alt+Down (standard Delphi TDBGrid lookup dropdown hotkey).
    if popup.0.is_null() {
        send_tagged_alt_down();
        popup = wait_for_popup(350);
    }

    // Stage 6: Enter (Delphi TDBGrid edit-mode key) + Alt+Down.
    if popup.0.is_null() {
        send_tagged_key(VK_RETURN);
        thread::sleep(Duration::from_millis(60));
        send_tagged_alt_down();
        popup = wait_for_popup(350);
    }

    if popup.0.is_null() {
        let fg = unsafe { GetForegroundWindow() };
        let focused = get_focused_child_in_window(drop_hwnd);
        let raw_inplace = find_grid_inplace_editor(grid_hwnd);
        log_bridge(&format!(
            "auto_ups: TPopupDataList did not open at ({carrier_x},{carrier_y}) arrow=({direct_arrow_x},{carrier_y}) fg=0x{:X} focus=0x{:X} inplace=0x{:X}",
            fg.0 as usize,
            focused.0 as usize,
            raw_inplace.0 as usize
        ));
        if had_prev {
            let _ = unsafe { SetCursorPos(prev_cursor.x, prev_cursor.y) };
        }
        return false;
    }

    // Click the "UPS" row (row 1, immediately beneath the highlighted "Auto-detect" row 0).
    if let Some(pr) = get_window_rect(popup) {
        let ups_rel_y = find_ups_row_rel_y(popup, pr);
        let click_x = pr.left + 45.min(((pr.right - pr.left) / 2).max(10));
        let click_y = pr.top + ups_rel_y;
        log_bridge(&format!(
            "auto_ups: clicking UPS at ({click_x},{click_y}) inside popup ({},{},{}x{})",
            pr.left,
            pr.top,
            pr.right - pr.left,
            pr.bottom - pr.top
        ));
        send_tagged_click(click_x, click_y);
    } else {
        send_tagged_key(VK_DOWN);
        thread::sleep(Duration::from_millis(30));
        send_tagged_key(VK_RETURN);
    }

    // Wait for PostalMate's "#32770" "Confirm" warning dialog and click "&Yes" automatically.
    let mut confirmed = wait_and_accept_ups_confirm_dialog(pm_pid, drop_hwnd, 800);

    // If the popup closed without triggering validation yet, focus TrackingEdit to commit the
    // cell and check once more for the Confirm dialog.
    if !confirmed
        && unsafe { IsWindowEnabled(drop_hwnd).as_bool() }
        && !tracking_edit_hwnd.0.is_null()
        && unsafe { IsWindow(tracking_edit_hwnd).as_bool() }
    {
        focus_control(drop_hwnd, tracking_edit_hwnd);
        confirmed = wait_and_accept_ups_confirm_dialog(pm_pid, drop_hwnd, 600);
    }
    log_bridge(&format!("auto_ups: done confirmed={confirmed}"));

    if had_prev {
        let _ = unsafe { SetCursorPos(prev_cursor.x, prev_cursor.y) };
    }

    true
}

/// Finds the currently visible `TPopupDataList` (or compatible Delphi dropdown popup) window.
fn find_visible_grid_popup(pm_pid: u32) -> HWND {
    if pm_pid == 0 {
        return HWND(std::ptr::null_mut());
    }
    for h in enum_process_top_windows(pm_pid, true) {
        let cls = get_class_name(h).to_ascii_lowercase();
        if cls.contains("popupdatalist")
            || cls.contains("popuplist")
            || cls.contains("lookuplistbox")
            || cls == "combolbox"
            || cls.contains("dropdown")
        {
            return h;
        }
    }
    HWND(std::ptr::null_mut())
}

/// Measures the exact vertical center of row 1 (`UPS`) inside `TPopupDataList` by locating
/// the blue selection highlight of row 0 (`Auto-detect`) via `PrintWindow` + `GetDIBits`.
/// Falls back cleanly to proportional row height (3/14 of popup height ≈ 35px at 96 DPI).
fn find_ups_row_rel_y(popup: HWND, popup_rect: RECT) -> i32 {
    let w = popup_rect.right - popup_rect.left;
    let h = popup_rect.bottom - popup_rect.top;
    let fallback = ((h - 2) * 3 / 14).clamp(24, (h - 6).max(24));

    if w < 40 || h < 40 {
        return fallback;
    }
    let Some(bgra) = capture_window_bgra(popup, w, h) else {
        return fallback;
    };

    // Scan vertical slice x=10..min(80, w-20) to detect Windows selection blue (#0078D7)
    // of the top highlighted "Auto-detect" row.
    let x_start = 10.min(w - 1);
    let x_end = (w - 22).clamp(x_start + 1, w);
    let mut blue_top: Option<i32> = None;
    let mut blue_bot: Option<i32> = None;

    for y in 0..h.min(60) {
        let mut blue_px = 0i32;
        for x in x_start..x_end {
            let idx = ((y * w + x) * 4) as usize;
            let b = bgra[idx] as i32;
            let g = bgra[idx + 1] as i32;
            let r = bgra[idx + 2] as i32;
            if b > 160 && b - r > 80 && g > 70 {
                blue_px += 1;
            }
        }
        if blue_px >= (x_end - x_start) / 3 {
            if blue_top.is_none() {
                blue_top = Some(y);
            }
            blue_bot = Some(y);
        } else if blue_top.is_some() {
            break;
        }
    }

    if let (Some(t), Some(b)) = (blue_top, blue_bot) {
        let row_h = (b - t + 1).clamp(16, 48);
        // Row 0 ("Auto-detect") sits near the top (t <= 8); Row 1 ("UPS") is immediately below it!
        if t <= 8 {
            return (b + 1 + row_h / 2).min(h - 4);
        }
    }

    fallback
}

/// Polls up to `timeout_ms` for PostalMate's `#32770` `"Confirm"` TaskDialog
/// (`DirectUIHWND` + `&Yes` + `&No`) that appears when changing a non-1Z row from
/// `Auto-Detect` to `UPS`, and clicks `&Yes` automatically.
fn wait_and_accept_ups_confirm_dialog(pm_pid: u32, drop_hwnd: HWND, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Some((dlg, yes_btn)) = find_ups_confirm_dialog(pm_pid, drop_hwnd) {
            return click_task_dialog_button(dlg, yes_btn);
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

/// Reliably clicks a Win32 `Button` hosted inside a Windows TaskDialog (`#32770` +
/// `DirectUIHWND` + `CtrlNotifySink`), even when the dialog is not currently foreground.
fn click_task_dialog_button(dlg: HWND, btn: HWND) -> bool {
    let wait_closed = |ms: u64| -> bool {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            if unsafe { !IsWindow(dlg).as_bool() || !IsWindowVisible(dlg).as_bool() } {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        unsafe { !IsWindow(dlg).as_bool() || !IsWindowVisible(dlg).as_bool() }
    };

    // Attempt 1: standard BM_CLICK (works immediately when dialog is active).
    let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
    if wait_closed(100) {
        return true;
    }

    // Attempt 2: direct client-area mouse click messages (works on inactive TaskDialogs).
    let lp = LPARAM((10 << 16) | 20);
    let _ = unsafe { PostMessageW(btn, WM_LBUTTONDOWN, WPARAM(MK_LBUTTON), lp) };
    let _ = unsafe { PostMessageW(btn, WM_LBUTTONUP, WPARAM(0), lp) };
    if wait_closed(120) {
        return true;
    }

    // Attempt 3: briefly activate dialog, send BM_CLICK, and restore previous foreground window.
    let prev_fg = unsafe { GetForegroundWindow() };
    bring_window_to_front(dlg);
    thread::sleep(Duration::from_millis(30));
    let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
    let closed = wait_closed(250);
    if !prev_fg.0.is_null() && prev_fg != dlg && unsafe { IsWindow(prev_fg).as_bool() } {
        bring_window_to_front(prev_fg);
    }
    closed
}

fn find_ups_confirm_dialog(pm_pid: u32, drop_hwnd: HWND) -> Option<(HWND, HWND)> {
    // Safety: this Confirm dialog is always modal over TFormDropOff, disabling it.
    if unsafe { IsWindowEnabled(drop_hwnd).as_bool() } {
        return None;
    }

    for h in enum_process_top_windows(pm_pid, true) {
        if h == drop_hwnd {
            break;
        }
        if unsafe { !IsWindowEnabled(h).as_bool() } {
            continue;
        }
        if get_class_name(h) != "#32770" {
            continue;
        }
        let title = normalize_caption(&get_window_text_safe(h));
        if !title.eq_ignore_ascii_case("Confirm") {
            continue;
        }

        let mut has_direct_ui = false;
        let mut yes_btn = HWND(std::ptr::null_mut());
        let mut has_no_btn = false;

        for child in enum_child_windows(h) {
            if unsafe { !IsWindowVisible(child).as_bool() } {
                continue;
            }
            let cls = get_class_name(child);
            if cls == "DirectUIHWND" {
                has_direct_ui = true;
            } else if cls == "Button" {
                let txt = normalize_caption(&get_window_text_safe(child));
                if txt.eq_ignore_ascii_case("Yes") {
                    yes_btn = child;
                } else if txt.eq_ignore_ascii_case("No") {
                    has_no_btn = true;
                }
            }
        }

        if has_direct_ui && !yes_btn.0.is_null() && has_no_btn {
            return Some((h, yes_btn));
        }
    }
    None
}

fn send_tagged_alt_down() {
    unsafe {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_DOWN,
                        dwFlags: KEYEVENTF_EXTENDEDKEY,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_DOWN,
                        dwFlags: KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwFlags: KEYEVENTF_KEYUP,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
        ];
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

pub fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut std::ffi::c_void)
}

pub fn get_window_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r).is_ok() } {
        Some(r)
    } else {
        None
    }
}

pub fn get_class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(h, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn get_window_text_local(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(h, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// Timeout-safe cross-process window text reader. Uses `SendMessageTimeoutW` with
/// `SMTO_ABORTIFHUNG` so closing or starting PostalMate can NEVER stall the low-level
/// hook thread and cause Windows to silently unhook `WH_KEYBOARD_LL`.
pub fn get_window_text_safe(h: HWND) -> String {
    if h.0.is_null() || unsafe { !IsWindow(h).as_bool() } {
        return String::new();
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    if pid == std::process::id() {
        return get_window_text_local(h);
    }
    if unsafe { IsHungAppWindow(h).as_bool() } {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let mut copied: usize = 0;
    let res = unsafe {
        SendMessageTimeoutW(
            h,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            CROSS_PROC_TIMEOUT_MS,
            Some(&mut copied),
        )
    };
    if res.0 == 0 || copied == 0 {
        String::new()
    } else {
        let n = copied.min(buf.len().saturating_sub(1));
        String::from_utf16_lossy(&buf[..n])
    }
}

fn is_checkbox_checked_safe(h: HWND) -> bool {
    if h.0.is_null() || unsafe { !IsWindow(h).as_bool() || IsHungAppWindow(h).as_bool() } {
        return false;
    }
    let mut state: usize = 0;
    let res = unsafe {
        SendMessageTimeoutW(
            h,
            BM_GETCHECK,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            CROSS_PROC_TIMEOUT_MS,
            Some(&mut state),
        )
    };
    res.0 != 0 && state == BST_CHECKED
}

fn normalize_caption(raw: &str) -> String {
    raw.replace('&', "")
        .replace("\r\n", " ")
        .replace('\n', " ")
        .trim()
        .to_string()
}

fn enum_process_top_windows(target_pid: u32, visible_only: bool) -> Vec<HWND> {
    struct Ctx {
        pid: u32,
        visible_only: bool,
        out: Vec<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        if ctx.visible_only && !IsWindowVisible(h).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == ctx.pid {
            ctx.out.push(h);
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        pid: target_pid,
        visible_only,
        out: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(cb), LPARAM((&mut ctx as *mut Ctx) as isize)) };
    ctx.out
}

fn enum_child_windows(parent: HWND) -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let out = &mut *(lp.0 as *mut Vec<HWND>);
        out.push(h);
        BOOL(1)
    }
    let mut out = Vec::new();
    let _ = unsafe {
        EnumChildWindows(
            parent,
            Some(cb),
            LPARAM((&mut out as *mut Vec<HWND>) as isize),
        )
    };
    out
}

/// Translates a `WH_KEYBOARD_LL` virtual key + scan code into its exact Unicode text using
/// live `GetAsyncKeyState(VK_SHIFT)` and `GetKeyState(VK_CAPITAL)` state (which are always
/// up-to-date inside a low-level hook, unlike `GetKeyboardState`).
pub fn translate_vk_to_string(vk: u32, scan_code: u32) -> Option<String> {
    let mut state = [0u8; 256];
    unsafe {
        if (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
            state[VK_SHIFT.0 as usize] = 0x80;
        }
        if (GetKeyState(VK_CAPITAL.0 as i32) as u16 & 0x0001) != 0 {
            state[VK_CAPITAL.0 as usize] = 0x01;
        }
        if (GetKeyState(VK_NUMLOCK.0 as i32) as u16 & 0x0001) != 0 {
            state[VK_NUMLOCK.0 as usize] = 0x01;
        }
        let layout = GetKeyboardLayout(0);
        let mut buf = [0u16; 8];
        // Flag 0x4 (Windows 10 1607+): do not disturb dead-key keyboard state.
        let count = ToUnicodeEx(vk, scan_code, &state, &mut buf, 0x0004, layout);
        if count > 0 {
            let s = String::from_utf16_lossy(&buf[..count as usize]);
            if !s.is_empty() && !s.chars().all(|c| c.is_control()) {
                return Some(s);
            }
        }
    }
    None
}

fn can_open_dropoff_from_home(
    dropoff_open: bool,
    main_ship_visible: bool,
    main_ship_window: isize,
    shipping_screen_open: bool,
    modal_over_main_ship: bool,
) -> bool {
    !dropoff_open
        && main_ship_visible
        && main_ship_window != 0
        && !shipping_screen_open
        && !modal_over_main_ship
}

/// Helper to create a null-terminated `PCWSTR` pointer cleanly.
#[allow(dead_code)]
pub fn as_pcwstr(wide: &[u16]) -> PCWSTR {
    PCWSTR(wide.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_auxiliary_classes_cover_tooltips_hints_and_shadows_only() {
        assert!(is_ignored_auxiliary_class("THintWindow"));
        assert!(is_ignored_auxiliary_class("SysShadow"));
        assert!(is_ignored_auxiliary_class("tooltips_class32"));
        assert!(is_ignored_auxiliary_class("#32768"));
        assert!(is_ignored_auxiliary_class("TBalloonHint"));

        // Real modals must NOT be ignored
        assert!(!is_ignored_auxiliary_class("#32770"));
        assert!(!is_ignored_auxiliary_class("TFormPMReceiptPrintConfirm"));
        assert!(!is_ignored_auxiliary_class("TFormOnlineError"));
        assert!(!is_ignored_auxiliary_class("TFormShipmentVoid"));
    }

    #[test]
    fn ups_access_point_upload_error_matcher_is_strict() {
        assert!(is_ups_access_point_upload_error(
            "UPS Access Point™ upload failed. Please enter the following tracking numbers into the UPS Access Point™ website to receive credit:\r\nTEST123"
        ));
        assert!(!is_ups_access_point_upload_error(
            "A package with this tracking number has already been recorded."
        ));
        assert!(!is_ups_access_point_upload_error(
            "Printer offline or out of paper."
        ));
    }

    #[test]
    fn open_dropoff_only_allowed_from_home_screen_never_mid_shipment() {
        // Home screen visible, no shipment open, no modal -> allowed
        assert!(can_open_dropoff_from_home(
            false, true, 0x1000, false, false
        ));

        // Mid-shipment (TFormMainShip hidden, shipping form visible) -> forbidden
        assert!(!can_open_dropoff_from_home(
            false, false, 0x1000, true, false
        ));
        // Even if TFormMainShip were visible while a shipping form is open -> forbidden
        assert!(!can_open_dropoff_from_home(
            false, true, 0x1000, true, false
        ));
        // Modal open over home screen -> forbidden
        assert!(!can_open_dropoff_from_home(
            false, true, 0x1000, false, true
        ));
        // Already on Drop-Off or no main window -> forbidden
        assert!(!can_open_dropoff_from_home(
            true, true, 0x1000, false, false
        ));
        assert!(!can_open_dropoff_from_home(false, true, 0, false, false));
    }
}
