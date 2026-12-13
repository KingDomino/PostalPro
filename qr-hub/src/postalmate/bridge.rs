//! Pure Win32 PostalMate (`PM_Win.exe`) bridge: dynamic control discovery, direct
//! tracking/RMA injection, seamless return-QR interception, 1-click `TDBGrid` carrier
//! dropdown fix, and verified `TFormPMReceiptPrintConfirm` (`Receipt Options`) auto-skip.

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
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, IsWindowEnabled, SendInput, SetFocus,
    ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, VK_CAPITAL, VK_DOWN,
    VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetCursorPos, GetDlgCtrlID, GetForegroundWindow,
    GetGUIThreadInfo, GetParent, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, PostMessageW, SendMessageW, SetCursorPos, SetForegroundWindow,
    ShowWindow, GUITHREADINFO, SW_RESTORE, WM_COMMAND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_SETTEXT,
};

use crate::config::PostalMateConfig;
use crate::postalmate::should_auto_intercept_in_postalmate;
use crate::wide::to_wide_null;

pub const SYNTHETIC_TAG: usize = 0x5050_524F; // "PPRO"

const BM_GETCHECK: u32 = 0x00F0;
const BM_CLICK: u32 = 0x00F5;
const BST_CHECKED: isize = 1;
const EM_SETSEL: u32 = 0x00B1;
const WM_CLEAR: u32 = 0x0303;
const EN_CHANGE: usize = 0x0300;
const MK_LBUTTON: usize = 0x0001;

#[derive(Debug, Clone, Default)]
pub struct DropOffControls {
    pub process_id: u32,
    pub dropoff_window: isize,
    pub main_ship_window: isize,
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

    pub fn is_record_enabled(&self) -> bool {
        let h = hwnd(self.record_button);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowEnabled(h).as_bool() }
    }

    pub fn is_delete_enabled(&self) -> bool {
        let h = hwnd(self.delete_button);
        !h.0.is_null() && unsafe { IsWindow(h).as_bool() && IsWindowEnabled(h).as_bool() }
    }

    pub fn is_no_receipts_checked(&self) -> bool {
        let h = hwnd(self.no_receipts_checkbox);
        if h.0.is_null() || unsafe { !IsWindow(h).as_bool() } {
            return false;
        }
        let state = unsafe { SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 };
        state == BST_CHECKED
    }
}

pub struct PostalMateBridge {
    pub current: DropOffControls,
    dismissed_dialogs: HashSet<isize>,
    allow_email_popup_until: Option<Instant>,
    recent_dropoff_until: Option<Instant>,
    dropdown_busy: Arc<AtomicBool>,
}

impl PostalMateBridge {
    pub fn new() -> Self {
        Self {
            current: DropOffControls::default(),
            dismissed_dialogs: HashSet::new(),
            allow_email_popup_until: None,
            recent_dropoff_until: None,
            dropdown_busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn refresh(&mut self) -> DropOffControls {
        let mut c = DropOffControls::default();
        let pid = find_postalmate_pid();
        c.process_id = pid;
        if pid == 0 {
            self.current = c.clone();
            return c;
        }

        for h in enum_process_top_windows(pid, true) {
            let cls = get_class_name(h);
            if cls == "TFormDropOff" {
                c.dropoff_window = h.0 as isize;
            } else if cls == "TFormMainShip" {
                c.main_ship_window = h.0 as isize;
            }
        }

        if c.dropoff_window != 0 {
            self.recent_dropoff_until = Some(Instant::now() + Duration::from_secs(10));
            populate_dropoff_children(&mut c);
        } else if c.main_ship_window != 0 {
            populate_main_dropoff_button(&mut c);
        }

        self.dismissed_dialogs
            .retain(|&raw| unsafe { IsWindow(hwnd(raw)).as_bool() });
        self.current = c.clone();
        c
    }

    pub fn is_postalmate_foreground(&self, hud_hwnd: HWND) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.0.is_null() {
            return false;
        }
        if !hud_hwnd.0.is_null() && fg == hud_hwnd {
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

    pub fn has_open_modal_over_dropoff(&self) -> bool {
        if !self.current.is_dropoff_open() {
            return false;
        }
        if unsafe { !IsWindowEnabled(hwnd(self.current.dropoff_window)).as_bool() } {
            return true;
        }
        for h in enum_process_top_windows(self.current.process_id, true) {
            let raw = h.0 as isize;
            if raw == self.current.dropoff_window || raw == self.current.main_ship_window {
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
        let text = get_window_text(edit_hwnd);
        if !should_auto_intercept_in_postalmate(&text) {
            return None;
        }

        // Immediately clear raw QR payload from TrackingEdit so PostalMate never ingests it.
        set_edit_text(edit_hwnd, "");
        Some(text)
    }

    /// Injects an extracted RMA or tracking string directly into PostalMate's Drop-Off
    /// `TrackingEdit` and clicks `OK` (never touching the user's clipboard).
    pub fn inject_tracking(
        &mut self,
        text: &str,
        return_focus_to_postalmate: bool,
    ) -> Result<String, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Empty tracking/RMA string".to_string());
        }

        let mut c = self.refresh();
        if c.process_id == 0 {
            return Err("PostalMate is not running".to_string());
        }

        // If PostalMate is sitting on the main screen, open Drop-Off automatically.
        if !c.is_dropoff_open() && c.main_dropoff_button != 0 {
            let btn = hwnd(c.main_dropoff_button);
            if unsafe { IsWindowEnabled(btn).as_bool() } {
                let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
                for _ in 0..20 {
                    thread::sleep(Duration::from_millis(50));
                    c = self.refresh();
                    if c.is_dropoff_open() && c.tracking_edit != 0 && c.ok_button != 0 {
                        break;
                    }
                }
            }
        }

        if !c.is_dropoff_open() || c.tracking_edit == 0 || c.ok_button == 0 {
            return Err("PostalMate Drop-Off screen is not open".to_string());
        }
        if unsafe { !IsWindowEnabled(hwnd(c.dropoff_window)).as_bool() } {
            return Err("PostalMate has a modal dialog open".to_string());
        }

        let edit_hwnd = hwnd(c.tracking_edit);
        let ok_hwnd = hwnd(c.ok_button);

        set_edit_text(edit_hwnd, trimmed);
        thread::sleep(Duration::from_millis(20));
        let _ = unsafe { PostMessageW(ok_hwnd, BM_CLICK, WPARAM(0), LPARAM(0)) };

        if return_focus_to_postalmate {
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
        }

        Ok(format!("Injected {trimmed} into PostalMate Drop-Off"))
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

    pub fn open_dropoff_from_main(&mut self) -> bool {
        let c = self.refresh();
        if c.is_dropoff_open() {
            bring_window_to_front(hwnd(c.dropoff_window));
            return true;
        }
        if c.main_dropoff_button != 0 {
            let btn = hwnd(c.main_dropoff_button);
            if unsafe { IsWindowEnabled(btn).as_bool() } {
                let _ = unsafe { PostMessageW(btn, BM_CLICK, WPARAM(0), LPARAM(0)) };
                return true;
            }
        }
        false
    }

    pub fn is_point_in_carrier_zone(&self, x: i32, y: i32, cfg: &PostalMateConfig) -> bool {
        if !self.current.is_dropoff_open() || self.current.grid == 0 {
            return false;
        }
        let drop = hwnd(self.current.dropoff_window);
        let grid = hwnd(self.current.grid);
        if unsafe { !IsWindowEnabled(drop).as_bool() || !IsWindowVisible(grid).as_bool() } {
            return false;
        }
        let Some(r) = get_window_rect(grid) else {
            return false;
        };
        if x < r.left || x > r.right || y < r.top || y > r.bottom {
            return false;
        }
        if y < r.top + 30 || x > r.right - 18 {
            return false;
        }
        let width = (r.right - r.left) as f32;
        let start_x = r.left + (width * cfg.carrier_col_start) as i32;
        let end_x = r.left + (width * cfg.carrier_col_end) as i32;
        x >= start_x && x <= end_x
    }

    pub fn trigger_carrier_dropdown(
        &self,
        from_mouse_click: bool,
        click_x: i32,
        click_y: i32,
        cfg: &PostalMateConfig,
    ) -> Option<String> {
        if !self.current.is_dropoff_open() || self.current.grid == 0 {
            return None;
        }
        if !from_mouse_click && !self.current.is_record_enabled() {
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

            if from_mouse_click {
                thread::sleep(Duration::from_millis(45));
                if is_grid_popup_open(pid) {
                    return;
                }
                let mut inplace = find_grid_inplace_editor(grid);
                if inplace.0.is_null() {
                    send_tagged_click(click_x, click_y);
                    thread::sleep(Duration::from_millis(40));
                    if is_grid_popup_open(pid) {
                        return;
                    }
                    inplace = find_grid_inplace_editor(grid);
                }
                send_tagged_alt_down();
                thread::sleep(Duration::from_millis(40));
                if !is_grid_popup_open(pid)
                    && !inplace.0.is_null()
                    && unsafe { IsWindowVisible(inplace).as_bool() }
                {
                    if let Some(ir) = get_window_rect(inplace) {
                        if ir.right - ir.left > 16 {
                            send_tagged_click(ir.right - 9, (ir.top + ir.bottom) / 2);
                        }
                    }
                }
            } else {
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
}

struct BusyReset(Arc<AtomicBool>);
impl Drop for BusyReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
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
        let txt = normalize_caption(&get_window_text(child));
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
        return unsafe { SendMessageW(chk, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED };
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
        SendMessageW(
            edit,
            WM_SETTEXT,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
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
    for h in enum_process_top_windows(cur_pid, false) {
        if get_window_text(h).trim() == title {
            return Some(h);
        }
    }
    None
}

fn find_postalmate_pid() -> u32 {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return 0;
        };
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut pid = 0u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("PM_Win.exe") {
                    pid = entry.th32ProcessID;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        pid
    }
}

fn populate_main_dropoff_button(c: &mut DropOffControls) {
    for h in enum_child_windows(hwnd(c.main_ship_window)) {
        if unsafe { !IsWindowVisible(h).as_bool() } {
            continue;
        }
        if get_class_name(h) == "TBitBtn" {
            let txt = normalize_caption(&get_window_text(h)).to_ascii_lowercase();
            if txt.contains("drop-off") {
                c.main_dropoff_button = h.0 as isize;
                return;
            }
        }
    }
}

fn populate_dropoff_children(c: &mut DropOffControls) {
    for h in enum_child_windows(hwnd(c.dropoff_window)) {
        let cls = get_class_name(h);
        let txt = normalize_caption(&get_window_text(h));
        let parent = unsafe { GetParent(h).unwrap_or(HWND(std::ptr::null_mut())) };
        let parent_txt = normalize_caption(&get_window_text(parent));

        match cls.as_str() {
            "TBitBtn" => {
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
                if txt.to_ascii_lowercase().contains("no receipt") {
                    c.no_receipts_checkbox = h.0 as isize;
                }
            }
            "TDBGrid" => {
                c.grid = h.0 as isize;
            }
            "TEdit" if unsafe { IsWindowVisible(h).as_bool() } => {
                let pl = parent_txt.to_ascii_lowercase();
                if pl.contains("tracking") || pl.contains("scan") {
                    c.tracking_edit = h.0 as isize;
                }
            }
            _ => {}
        }
    }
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
            | "IME"
            | "MSCTFIME UI"
            | "ComboLBox"
            | "GDI+ Hook Window Class"
    ) || lower.starts_with("chrome_")
        || lower.starts_with("base_power")
        || lower.contains("popup")
        || lower.contains("lookuplistbox")
        || lower.contains("hintwindow")
}

fn send_tagged_click(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_LEFTUP,
                        dwExtraInfo: SYNTHETIC_TAG,
                        ..zeroed()
                    },
                },
            },
        ];
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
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

pub fn get_window_text(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(h, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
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
    let _ = unsafe { EnumChildWindows(parent, Some(cb), LPARAM((&mut out as *mut Vec<HWND>) as isize)) };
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

/// Helper to create a null-terminated `PCWSTR` pointer cleanly.
#[allow(dead_code)]
pub fn as_pcwstr(wide: &[u16]) -> PCWSTR {
    PCWSTR(wide.as_ptr())
}
