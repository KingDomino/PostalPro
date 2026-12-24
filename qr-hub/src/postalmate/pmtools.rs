//! Pure Win32 + UI Automation bridge for **PMTools (`PMTools.exe`)** — specifically the
//! **PIMMS** (*Package Inventory & Mail Management Service*) **Package Check Out** tab.
//!
//! Discovery runs strictly with lightweight, timeout-safe Win32 window queries so the
//! 75 ms worker tick stays instant. Only when the associate clicks **Check All** does a
//! background thread invoke COM `IUIAutomation` (`IUIAutomationGridPattern` +
//! `IUIAutomationTogglePattern`) against `dgvCheckOutList` to check every unchecked row
//! (including off-screen scrolled rows for boxholders with 100+ pending packages).

use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use windows::core::BSTR;
use windows::Win32::Foundation::{
    CloseHandle, BOOL, HWND, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationGridPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, ToggleState_On, TreeScope_Descendants,
    UIA_CheckBoxControlTypeId, UIA_GridPatternId, UIA_ScrollBarControlTypeId, UIA_TogglePatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClientRect, GetForegroundWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsHungAppWindow, IsWindow, IsWindowVisible, SendMessageTimeoutW,
    GWL_EXSTYLE, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
};

const MK_LBUTTON: usize = 0x0001;
const MSG_TIMEOUT_MS: u32 = 150;

use crate::postalmate::bridge::{get_class_name, get_window_rect, get_window_text_safe, hwnd};

/// Live snapshot of discovered PMTools PIMMS Package Check Out controls.
#[derive(Debug, Clone, Default)]
pub struct PmToolsControls {
    pub process_id: u32,
    pub pimms_window: isize,
    pub checkout_tab_page: isize,
    pub grid: isize,
    pub release_button: isize,
    pub submit_button: isize,
    pub count_label: isize,
    pub pending_count: Option<usize>,
    pub pmb_label: Option<String>,
}

impl PmToolsControls {
    pub fn is_checkout_open(&self) -> bool {
        let win = hwnd(self.pimms_window);
        let tab = hwnd(self.checkout_tab_page);
        let grid = hwnd(self.grid);
        !win.0.is_null()
            && !tab.0.is_null()
            && !grid.0.is_null()
            && unsafe {
                IsWindow(win).as_bool()
                    && IsWindowVisible(win).as_bool()
                    && IsWindow(tab).as_bool()
                    && IsWindowVisible(tab).as_bool()
                    && IsWindow(grid).as_bool()
                    && IsWindowVisible(grid).as_bool()
            }
    }
}

/// Live atomic progress shared between the background UIA Check-All thread and the overlay.
#[derive(Debug, Default)]
pub struct CheckAllProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

impl CheckAllProgress {
    pub fn reset(&self) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> (usize, usize) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

/// Result summary returned when a Check-All pass completes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckAllSummary {
    pub total: usize,
    pub newly_checked: usize,
    pub already_checked: usize,
    pub failed: usize,
    pub diag: String,
}

impl CheckAllSummary {
    pub fn checked_total(&self) -> usize {
        self.newly_checked + self.already_checked
    }
}

pub struct PmToolsBridge {
    pub current: PmToolsControls,
}

impl PmToolsBridge {
    pub fn new() -> Self {
        Self {
            current: PmToolsControls::default(),
        }
    }

    pub fn reset(&mut self) {
        self.current = PmToolsControls::default();
    }

    /// Discovers running `PMTools.exe` processes, the PIMMS top-level window, and — when
    /// the **Package Check Out** tab is active — its `DataGridView`, `Submit` button, and
    /// pending package count label.
    pub fn refresh(&mut self) -> PmToolsControls {
        let pids = find_all_pmtools_pids();
        if pids.is_empty() {
            self.current = PmToolsControls::default();
            return self.current.clone();
        }

        let (pid, pimms_hwnd) = select_active_pmtools_pid(&pids);
        let mut c = PmToolsControls {
            process_id: pid,
            pimms_window: pimms_hwnd.map(|h| h.0 as isize).unwrap_or(0),
            ..Default::default()
        };

        if let Some(pimms) = pimms_hwnd {
            if unsafe { !IsHungAppWindow(pimms).as_bool() } {
                populate_checkout_controls(pimms, &mut c);
            }
        }

        self.current = c.clone();
        c
    }

    /// Returns `true` when PMTools (or our Check All overlay button) is the active foreground window.
    pub fn is_pmtools_foreground(&self, check_all_hwnd: HWND) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.0.is_null() {
            return false;
        }
        if !check_all_hwnd.0.is_null() && fg == check_all_hwnd {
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

    /// Returns `true` when PMTools has a modal dialog or another enabled top-level window
    /// stacked above the PIMMS window (e.g., confirmation popup or signature dialog), so our
    /// Check All button hides cleanly instead of floating over popups.
    pub fn has_open_modal_over_pimms(&self) -> bool {
        if self.current.pimms_window == 0 {
            return false;
        }
        let pimms = hwnd(self.current.pimms_window);
        if unsafe { !IsWindowEnabled(pimms).as_bool() } {
            return true;
        }
        for h in enum_process_top_windows(self.current.process_id, true) {
            if h.0 as isize == self.current.pimms_window {
                break;
            }
            if unsafe { !IsWindowEnabled(h).as_bool() } {
                continue;
            }
            if is_non_modal_overlay(h) {
                continue;
            }
            let cls = get_class_name(h);
            if is_ignored_aux_class(&cls) {
                continue;
            }
            return true;
        }
        false
    }
}

/// Checks every unchecked `CHK` checkbox in PMTools's `dgvCheckOutList` grid via COM
/// UI Automation. Runs safely on a background worker thread without blocking hooks or UI.
pub fn execute_check_all_packages(
    grid_hwnd_raw: isize,
    progress: Arc<CheckAllProgress>,
) -> Result<CheckAllSummary, String> {
    progress.reset();
    let grid_hwnd = hwnd(grid_hwnd_raw);
    if grid_hwnd.0.is_null()
        || unsafe { !IsWindow(grid_hwnd).as_bool() || !IsWindowVisible(grid_hwnd).as_bool() }
    {
        return Err("Package Check Out grid is no longer open".to_string());
    }

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = if hr == S_OK || hr == S_FALSE {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(format!("COM initialization failed ({hr:?})"));
        };
        let _com = ComGuard(should_uninit);

        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Failed to initialize UI Automation: {e}"))?;
        let grid_el = uia
            .ElementFromHandle(grid_hwnd)
            .map_err(|e| format!("Could not attach to PMTools package grid: {e}"))?;

        // Read total row count up front for accurate live progress on 100+ package lists.
        let expected_rows = grid_el
            .GetCurrentPatternAs::<IUIAutomationGridPattern>(UIA_GridPatternId)
            .ok()
            .and_then(|g| g.CurrentRowCount().ok())
            .filter(|&n| n > 0)
            .map(|n| n as usize);
        if let Some(n) = expected_rows {
            progress.total.store(n, Ordering::Relaxed);
        }

        // Fast O(rows) path via RawViewWalker: in .NET 8 WinForms DataGridView,
        // IUIAutomationGridPattern::GetItem returns E_NOTIMPL, while walking direct row
        // children lands straight on column 0 (`CHK Row N`) and column 1 (`PKG ID Row N`)
        // in O(1) per row without scanning all 13 columns.
        if let Ok(summary) = check_all_via_row_walker(grid_hwnd, &uia, &grid_el, &progress) {
            if summary.total > 0 || expected_rows == Some(0) {
                return Ok(summary);
            }
        }

        // Fallback path: walk descendant checkbox elements under the DataGridView.
        check_all_via_descendants(grid_hwnd, &uia, &grid_el, &progress)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellOutcome {
    NewlyChecked,
    AlreadyChecked,
    Failed,
}

unsafe fn check_all_via_row_walker(
    grid_hwnd: HWND,
    uia: &IUIAutomation,
    grid_el: &IUIAutomationElement,
    progress: &CheckAllProgress,
) -> Result<CheckAllSummary, String> {
    let walker = uia
        .RawViewWalker()
        .map_err(|e| format!("RawViewWalker failed: {e}"))?;

    // Collect (checkbox_cell, commit_sibling_cell) for every data row in O(rows).
    let mut rows: Vec<(IUIAutomationElement, Option<IUIAutomationElement>)> = Vec::new();
    let mut child_opt = walker.GetFirstChildElement(grid_el).ok();
    while let Some(row_el) = child_opt {
        let next = walker.GetNextSiblingElement(&row_el).ok();

        let is_scrollbar = row_el
            .CurrentControlType()
            .is_ok_and(|ct| ct == UIA_ScrollBarControlTypeId);
        let is_header_row = row_el
            .CurrentName()
            .is_ok_and(|n| n.to_string().eq_ignore_ascii_case("Top Row"));

        if !is_scrollbar && !is_header_row {
            // Inspect up to the first 4 cells of the row to locate the CHK checkbox cell
            // and an adjacent read-only sibling cell (for EndEdit commit).
            let mut chk_cell: Option<IUIAutomationElement> = None;
            let mut sibling_cell: Option<IUIAutomationElement> = None;
            let mut cell_opt = walker.GetFirstChildElement(&row_el).ok();
            let mut col_idx = 0;
            while let Some(cell) = cell_opt {
                let next_cell = walker.GetNextSiblingElement(&cell).ok();
                if chk_cell.is_none() && is_checkbox_cell(&cell) {
                    chk_cell = Some(cell);
                } else if sibling_cell.is_none() {
                    sibling_cell = Some(cell);
                }
                col_idx += 1;
                if (chk_cell.is_some() && sibling_cell.is_some()) || col_idx >= 4 {
                    break;
                }
                cell_opt = next_cell;
            }
            if let Some(chk) = chk_cell {
                rows.push((chk, sibling_cell));
            }
        }

        child_opt = next;
    }

    let total = rows.len();
    progress.total.store(total, Ordering::Relaxed);
    if total == 0 {
        return Ok(CheckAllSummary::default());
    }

    let mut summary = CheckAllSummary {
        total,
        ..Default::default()
    };

    for (idx, (cell, sibling)) in rows.iter().enumerate() {
        let mut diag_buf = if idx == 0 { Some(String::new()) } else { None };
        match ensure_cell_checked(grid_hwnd, cell, sibling.as_ref(), diag_buf.as_mut()) {
            CellOutcome::NewlyChecked => summary.newly_checked += 1,
            CellOutcome::AlreadyChecked => summary.already_checked += 1,
            CellOutcome::Failed => summary.failed += 1,
        }
        if let Some(d) = diag_buf {
            summary.diag = d;
        }
        progress.done.store(idx + 1, Ordering::Relaxed);
    }

    Ok(summary)
}

unsafe fn check_all_via_descendants(
    grid_hwnd: HWND,
    uia: &IUIAutomation,
    grid_el: &IUIAutomationElement,
    progress: &CheckAllProgress,
) -> Result<CheckAllSummary, String> {
    let cond = uia
        .CreateTrueCondition()
        .map_err(|e| format!("CreateTrueCondition failed: {e}"))?;
    let elements = grid_el
        .FindAll(TreeScope_Descendants, &cond)
        .map_err(|e| format!("FindAll failed: {e}"))?;
    let len = elements.Length().unwrap_or(0);

    let mut checkboxes = Vec::new();
    for i in 0..len {
        if let Ok(el) = elements.GetElement(i) {
            if is_checkbox_cell(&el) {
                checkboxes.push(el);
            }
        }
    }

    let total = checkboxes.len();
    progress.total.store(total, Ordering::Relaxed);
    let mut summary = CheckAllSummary {
        total,
        ..Default::default()
    };

    for (idx, cell) in checkboxes.iter().enumerate() {
        let mut diag_buf = if idx == 0 { Some(String::new()) } else { None };
        match ensure_cell_checked(grid_hwnd, cell, None, diag_buf.as_mut()) {
            CellOutcome::NewlyChecked => summary.newly_checked += 1,
            CellOutcome::AlreadyChecked => summary.already_checked += 1,
            CellOutcome::Failed => summary.failed += 1,
        }
        if let Some(d) = diag_buf {
            summary.diag = d;
        }
        progress.done.store(idx + 1, Ordering::Relaxed);
    }

    Ok(summary)
}

unsafe fn is_checkbox_cell(cell: &IUIAutomationElement) -> bool {
    if cell
        .CurrentControlType()
        .is_ok_and(|ct| ct == UIA_CheckBoxControlTypeId)
    {
        return true;
    }
    if cell
        .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        .is_ok()
    {
        return true;
    }
    cell.CurrentName()
        .is_ok_and(|n| n.to_string().to_ascii_uppercase().starts_with("CHK "))
}

unsafe fn is_cell_checked(cell: &IUIAutomationElement) -> Option<bool> {
    if let Ok(toggle) = cell.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
    {
        if let Ok(state) = toggle.CurrentToggleState() {
            return Some(state == ToggleState_On);
        }
    }
    if let Ok(val) = cell.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
        if let Ok(v) = val.CurrentValue() {
            let s = v.to_string();
            if s.eq_ignore_ascii_case("true") {
                return Some(true);
            }
            if s.eq_ignore_ascii_case("false") {
                return Some(false);
            }
        }
    }
    None
}

unsafe fn send_client_click(grid_hwnd: HWND, cx: i32, cy: i32) -> bool {
    let lp = LPARAM(((cy & 0xFFFF) << 16 | (cx & 0xFFFF)) as isize);
    let mut r1 = 0usize;
    let mut r2 = 0usize;
    let ok1 = SendMessageTimeoutW(
        grid_hwnd,
        WM_LBUTTONDOWN,
        WPARAM(MK_LBUTTON),
        lp,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        MSG_TIMEOUT_MS,
        Some(&mut r1),
    )
    .0 != 0;
    let ok2 = SendMessageTimeoutW(
        grid_hwnd,
        WM_LBUTTONUP,
        WPARAM(0),
        lp,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        MSG_TIMEOUT_MS,
        Some(&mut r2),
    )
    .0 != 0;
    ok1 && ok2
}

unsafe fn click_cell_in_grid(
    grid_hwnd: HWND,
    cell: &IUIAutomationElement,
) -> Result<(i32, i32), String> {
    let rect = cell
        .CurrentBoundingRectangle()
        .map_err(|e| format!("rect_err={e}"))?;
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return Err(format!(
            "empty_rect=({},{},{},{})",
            rect.left, rect.top, rect.right, rect.bottom
        ));
    }
    let mut pt = POINT {
        x: rect.left + w / 2,
        y: rect.top + h / 2,
    };
    if !ScreenToClient(grid_hwnd, &mut pt).as_bool() {
        return Err("ScreenToClient_failed".to_string());
    }
    let mut client = RECT::default();
    if GetClientRect(grid_hwnd, &mut client).is_ok()
        && (pt.x < 0 || pt.y < 0 || pt.x >= client.right || pt.y >= client.bottom)
    {
        return Err(format!(
            "offscreen_pt=({},{})_client={}x{}",
            pt.x, pt.y, client.right, client.bottom
        ));
    }
    if send_client_click(grid_hwnd, pt.x, pt.y) {
        Ok((pt.x, pt.y))
    } else {
        Err(format!("send_click_failed_at=({},{})", pt.x, pt.y))
    }
}

unsafe fn send_space_to_grid(grid_hwnd: HWND) -> bool {
    let mut r1 = 0usize;
    let mut r2 = 0usize;
    let ok1 = SendMessageTimeoutW(
        grid_hwnd,
        WM_KEYDOWN,
        WPARAM(VK_SPACE.0 as usize),
        LPARAM(0x0039_0001),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        MSG_TIMEOUT_MS,
        Some(&mut r1),
    )
    .0 != 0;
    let ok2 = SendMessageTimeoutW(
        grid_hwnd,
        WM_KEYUP,
        WPARAM(VK_SPACE.0 as usize),
        LPARAM((0xC039_0001u32) as isize),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        MSG_TIMEOUT_MS,
        Some(&mut r2),
    )
    .0 != 0;
    ok1 && ok2
}

unsafe fn ensure_cell_checked(
    grid_hwnd: HWND,
    cell: &IUIAutomationElement,
    commit_sibling: Option<&IUIAutomationElement>,
    mut diag: Option<&mut String>,
) -> CellOutcome {
    let init_state = is_cell_checked(cell);
    if init_state == Some(true) {
        if let Some(d) = diag.as_deref_mut() {
            d.push_str("already=true");
        }
        return CellOutcome::AlreadyChecked;
    }

    // Helper: move focus briefly to a read-only sibling cell on the same row so WinForms
    // DataGridView runs EndEdit() and commits EditedFormattedValue into cell.Value before
    // we verify `is_cell_checked(cell)`.
    let commit_edit = || {
        if let Some(sib) = commit_sibling {
            let _ = sib.SetFocus();
        }
    };

    // Focus the cell first: in .NET 8 WinForms DataGridView, SetFocus() sets CurrentCell
    // (scrolling off-screen rows into view) and selects the cell so Click / Toggle / Space work.
    let focus_res = cell.SetFocus();
    if let Some(d) = diag.as_deref_mut() {
        d.push_str(&format!("init={init_state:?} focus={}", focus_res.is_ok()));
    }

    // Tier 1: Direct client-coordinate mouse click on the checkbox cell inside DataGridView.
    // Triggers WinForms's real OnMouseDown -> OnMouseUp -> OnCellClick -> OnCellContentClick
    // pipeline without moving the physical cursor.
    match click_cell_in_grid(grid_hwnd, cell) {
        Ok((cx, cy)) => {
            commit_edit();
            let after = is_cell_checked(cell);
            if let Some(d) = diag.as_deref_mut() {
                d.push_str(&format!(" click=({cx},{cy})->after={after:?}"));
            }
            if after == Some(true) {
                return CellOutcome::NewlyChecked;
            }
        }
        Err(e) => {
            if let Some(d) = diag.as_deref_mut() {
                d.push_str(&format!(" click_err={e}"));
            }
        }
    }

    // Tier 2: UIA TogglePattern::Toggle() (with cell focused/selected).
    let _ = cell.SetFocus();
    if let Ok(toggle) = cell.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
    {
        let tog_res = toggle.Toggle();
        commit_edit();
        let after = is_cell_checked(cell);
        if let Some(d) = diag.as_deref_mut() {
            d.push_str(&format!(" toggle={tog_res:?}->after={after:?}"));
        }
        if after == Some(true) {
            return CellOutcome::NewlyChecked;
        }
    }

    // Tier 3: Spacebar keystroke to the focused DataGridView cell.
    let _ = cell.SetFocus();
    let sp_ok = send_space_to_grid(grid_hwnd);
    commit_edit();
    let after_sp = is_cell_checked(cell);
    if let Some(d) = diag.as_deref_mut() {
        d.push_str(&format!(" space={sp_ok}->after={after_sp:?}"));
    }
    if after_sp == Some(true) {
        return CellOutcome::NewlyChecked;
    }

    // Tier 4: ValuePattern::SetValue("True").
    let _ = cell.SetFocus();
    if let Ok(val) = cell.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
        let true_val = BSTR::from("True");
        let val_res = val.SetValue(&true_val);
        commit_edit();
        let after = is_cell_checked(cell);
        if let Some(d) = diag {
            d.push_str(&format!(" setval={val_res:?}->after={after:?}"));
        }
        if after == Some(true) {
            return CellOutcome::NewlyChecked;
        }
    }

    CellOutcome::Failed
}

fn populate_checkout_controls(pimms_hwnd: HWND, out: &mut PmToolsControls) {
    let mut tab_page = HWND(std::ptr::null_mut());
    for child in enum_child_windows(pimms_hwnd) {
        if unsafe { !IsWindowVisible(child).as_bool() } {
            continue;
        }
        let cls = get_class_name(child);
        if is_winforms_window_class(&cls) {
            let txt = normalize_caption(&get_window_text_safe(child));
            if txt.eq_ignore_ascii_case("Package Check Out") {
                tab_page = child;
                break;
            }
        }
    }

    if tab_page.0.is_null() {
        return;
    }
    out.checkout_tab_page = tab_page.0 as isize;

    for child in enum_child_windows(tab_page) {
        if unsafe { !IsWindowVisible(child).as_bool() } {
            continue;
        }
        let cls = get_class_name(child);
        let txt = normalize_caption(&get_window_text_safe(child));

        if out.grid == 0 && is_winforms_window_class(&cls) && txt.is_empty() {
            if let Some(r) = get_window_rect(child) {
                let w = r.right - r.left;
                let h = r.bottom - r.top;
                if w >= 300 && h >= 120 {
                    out.grid = child.0 as isize;
                }
            }
        } else if out.release_button == 0
            && is_winforms_button_class(&cls)
            && txt.to_ascii_lowercase().contains("release to recipient")
        {
            out.release_button = child.0 as isize;
        } else if out.submit_button == 0
            && is_winforms_button_class(&cls)
            && txt.eq_ignore_ascii_case("Submit")
        {
            out.submit_button = child.0 as isize;
        } else if out.count_label == 0 && is_winforms_static_class(&cls) {
            if let Some(count) = parse_pending_item_count(&txt) {
                out.count_label = child.0 as isize;
                out.pending_count = Some(count);
                out.pmb_label = parse_pmb_label(&txt);
            }
        }
    }
}

fn find_all_pmtools_pids() -> Vec<u32> {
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
                if name.eq_ignore_ascii_case("PMTools.exe") {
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

fn select_active_pmtools_pid(pids: &[u32]) -> (u32, Option<HWND>) {
    for &pid in pids {
        for h in enum_process_top_windows(pid, true) {
            if unsafe { IsHungAppWindow(h).as_bool() } {
                continue;
            }
            let cls = get_class_name(h);
            if !is_winforms_window_class(&cls) {
                continue;
            }
            let title = get_window_text_safe(h);
            if is_pimms_window_title(&title) {
                return (pid, Some(h));
            }
        }
    }
    (pids[0], None)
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

fn is_non_modal_overlay(h: HWND) -> bool {
    let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 };
    (ex & WS_EX_TRANSPARENT.0) != 0 || (ex & WS_EX_NOACTIVATE.0) != 0
}

fn is_ignored_aux_class(cls: &str) -> bool {
    cls.eq_ignore_ascii_case("SysShadow")
        || cls.eq_ignore_ascii_case("tooltips_class32")
        || cls.eq_ignore_ascii_case("MicrosoftWindowsTooltip")
        || cls == "#32768"
}

fn normalize_caption(raw: &str) -> String {
    raw.replace('&', "")
        .replace("\r\n", " ")
        .replace('\n', " ")
        .trim()
        .to_string()
}

/// Returns `true` for PMTools's PIMMS window title
/// (`"Package Inventory & Mail Management Service"`).
pub fn is_pimms_window_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.contains("package inventory") && lower.contains("mail management")
}

pub fn is_winforms_window_class(cls: &str) -> bool {
    cls.starts_with("WindowsForms10.Window.8.app.")
}

pub fn is_winforms_static_class(cls: &str) -> bool {
    cls.starts_with("WindowsForms10.Static.app.")
}

pub fn is_winforms_button_class(cls: &str) -> bool {
    cls.starts_with("WindowsForms10.Button.app.")
}

/// Parses the pending package count from PIMMS's status label, e.g.
/// `"6 inventory item(s) for PMB 305"` -> `Some(6)`.
pub fn parse_pending_item_count(text: &str) -> Option<usize> {
    let lower = text.trim().to_ascii_lowercase();
    if !lower.contains("inventory item") {
        return None;
    }
    let first_tok = lower.split_whitespace().next()?;
    first_tok.parse::<usize>().ok()
}

/// Extracts the mailbox label (e.g. `"PMB 305"`) from `"6 inventory item(s) for PMB 305"`.
pub fn parse_pmb_label(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let idx = lower.find(" for ")?;
    let rest = trimmed[idx + 5..].trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pending_item_count_and_pmb_label() {
        assert_eq!(
            parse_pending_item_count("6 inventory item(s) for PMB 305"),
            Some(6)
        );
        assert_eq!(
            parse_pending_item_count("142 inventory item(s) for PMB 104"),
            Some(142)
        );
        assert_eq!(
            parse_pending_item_count("0 inventory item(s) for PMB 305"),
            Some(0)
        );
        assert_eq!(parse_pending_item_count("Package Check Out"), None);
        assert_eq!(parse_pending_item_count(""), None);

        assert_eq!(
            parse_pmb_label("6 inventory item(s) for PMB 305").as_deref(),
            Some("PMB 305")
        );
        assert_eq!(parse_pmb_label("No items"), None);
    }

    #[test]
    fn matches_pimms_window_title_and_winforms_classes() {
        assert!(is_pimms_window_title(
            "Package Inventory & Mail Management Service"
        ));
        assert!(is_pimms_window_title(
            "Package Inventory  Mail Management Service"
        ));
        assert!(!is_pimms_window_title(
            "PMTools Workbench ver 18.8.2102  PostalAnnex"
        ));
        assert!(is_winforms_window_class(
            "WindowsForms10.Window.8.app.0.13f2da9_r3_ad1"
        ));
        assert!(is_winforms_static_class(
            "WindowsForms10.Static.app.0.13f2da9_r3_ad1"
        ));
        assert!(is_winforms_button_class(
            "WindowsForms10.Button.app.0.13f2da9_r3_ad1"
        ));
        assert!(!is_winforms_window_class("TFormDropOff"));
    }
}
