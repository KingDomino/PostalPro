//! Pure Win32 Windows system tray icon (`Shell_NotifyIconW`) + native popup context menu
//! for Postal Pro. Runs on the PostalMate Win32 message-pump thread with zero extra crates.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, GetCursorPos, PostMessageW, RegisterClassExW,
    RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu, HICON,
    ICONINFO, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::icon::render_icon_rgba;
use crate::wide::to_wide_null;

const WM_TRAYICON: u32 = WM_APP + 0x20;
const TRAY_ICON_ID: u32 = 1;

const IDM_STATUS: usize = 1001;
const IDM_SETTINGS: usize = 1003;
const IDM_CHECK_UPDATES: usize = 1004;
const IDM_TOGGLE_ENABLED: usize = 1010;
const IDM_TOGGLE_HUD: usize = 1011;
const IDM_TOGGLE_QUICK_DROPOFF: usize = 1012;
const IDM_TOGGLE_SKIP_EMAIL: usize = 1013;
const IDM_RESET_POSITIONS: usize = 1014;
const IDM_TOGGLE_PMTOOLS_CHECK_ALL: usize = 1015;
const IDM_TOGGLE_DROPOFF_QR_ALIAS: usize = 1016;
const IDM_OPEN_LOG: usize = 1020;
const IDM_EXIT: usize = 1099;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenSettings,
    CheckUpdates,
    ToggleEnabled,
    ToggleHud,
    ToggleDropOffQrAlias,
    ToggleQuickDropOff,
    ToggleSkipEmail,
    TogglePmToolsCheckAll,
    ResetOverlayPositions,
    OpenLog,
    Exit,
}

#[derive(Debug, Clone)]
pub struct TrayMenuState {
    pub status_line: String,
    pub enabled: bool,
    pub show_dropoff_hud: bool,
    pub show_dropoff_qr_alias: bool,
    pub show_quick_dropoff: bool,
    pub auto_skip_email: bool,
    pub show_pmtools_check_all: bool,
}

impl Default for TrayMenuState {
    fn default() -> Self {
        Self {
            status_line: "Postal Pro \u{2014} Waiting for PostalMate...".to_string(),
            enabled: true,
            show_dropoff_hud: true,
            show_dropoff_qr_alias: true,
            show_quick_dropoff: true,
            auto_skip_email: true,
            show_pmtools_check_all: true,
        }
    }
}

struct TrayRuntime {
    hwnd: HWND,
    hicon: HICON,
    taskbar_created_msg: u32,
    menu_state: TrayMenuState,
    last_tooltip: String,
    pending_actions: Vec<TrayAction>,
}

thread_local! {
    static TRAY_RT: RefCell<Option<TrayRuntime>> = const { RefCell::new(None) };
}

pub struct TrayIcon {
    hwnd: HWND,
}

impl TrayIcon {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("PostalProTrayHostClass");
        let title = to_wide_null("Postal Pro Tray Host");
        let taskbar_msg_name = to_wide_null("TaskbarCreated");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..zeroed()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let hicon = create_postalpro_hicon(32)?;
            let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr()));
            let initial_tip = "Postal Pro \u{2014} Running in background (click for Settings)";

            add_notify_icon(hwnd, hicon, initial_tip);

            let rt = TrayRuntime {
                hwnd,
                hicon,
                taskbar_created_msg,
                menu_state: TrayMenuState::default(),
                last_tooltip: initial_tip.to_string(),
                pending_actions: Vec::new(),
            };

            TRAY_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn update_state(&self, new_state: TrayMenuState, tooltip: &str) {
        let mut modify_args: Option<(HWND, HICON, String)> = None;
        TRAY_RT.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return;
            };
            if let Some(rt) = borrow.as_mut() {
                rt.menu_state = new_state;
                if rt.last_tooltip != tooltip {
                    rt.last_tooltip = tooltip.to_string();
                    modify_args = Some((rt.hwnd, rt.hicon, rt.last_tooltip.clone()));
                }
            }
        });
        if let Some((hwnd, hicon, tip)) = modify_args {
            unsafe {
                modify_notify_tip(hwnd, hicon, &tip);
            }
        }
    }

    pub fn show_balloon(&self, title: &str, body: &str) {
        let hwnd = self.hwnd;
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            nid.uFlags = NIF_INFO;
            nid.dwInfoFlags = NIIF_INFO;
            copy_wide_into(&mut nid.szInfoTitle, title);
            copy_wide_into(&mut nid.szInfo, body);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn take_actions(&self) -> Vec<TrayAction> {
        TRAY_RT.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return Vec::new();
            };
            borrow
                .as_mut()
                .map(|rt| std::mem::take(&mut rt.pending_actions))
                .unwrap_or_default()
        })
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let taken = TRAY_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let mut nid: NOTIFYICONDATAW = zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = rt.hwnd;
                nid.uID = TRAY_ICON_ID;
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = DestroyIcon(rt.hicon);
                let _ = DestroyWindow(rt.hwnd);
            }
        }
    }
}

fn copy_wide_into(dst: &mut [u16], src: &str) {
    let encoded: Vec<u16> = src.encode_utf16().collect();
    let max_len = dst.len().saturating_sub(1);
    let n = encoded.len().min(max_len);
    dst[..n].copy_from_slice(&encoded[..n]);
    dst[n] = 0;
}

unsafe fn add_notify_icon(hwnd: HWND, hicon: HICON, tooltip: &str) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn modify_notify_tip(hwnd: HWND, hicon: HICON, tooltip: &str) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_ICON | NIF_TIP;
    nid.hIcon = hicon;
    copy_wide_into(&mut nid.szTip, tooltip);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

/// Builds a crisp Win32 `HICON` directly from our procedural RGBA Postal Pro icon so it
/// renders cleanly in the system tray on every Windows build target.
unsafe fn create_postalpro_hicon(size: u32) -> Option<HICON> {
    let rgba = render_icon_rgba(size);
    if rgba.len() != (size * size * 4) as usize {
        return None;
    }

    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size as i32,
        biHeight: -(size as i32), // top-down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..zeroed()
    };

    let mut bits_ptr: *mut std::ffi::c_void = null_mut();
    let hbm_color: HBITMAP =
        CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?;
    if bits_ptr.is_null() {
        let _ = DeleteObject(hbm_color);
        return None;
    }

    // Convert RGBA -> BGRA for Windows 32-bit icon DIB
    let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (size * size * 4) as usize);
    for px in 0..(size * size) as usize {
        let i = px * 4;
        dst[i] = rgba[i + 2]; // B
        dst[i + 1] = rgba[i + 1]; // G
        dst[i + 2] = rgba[i]; // R
        dst[i + 3] = rgba[i + 3]; // A
    }

    let hbm_mask: HBITMAP = CreateBitmap(size as i32, size as i32, 1, 1, None);
    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = CreateIconIndirect(&icon_info).ok();
    let _ = DeleteObject(hbm_color);
    let _ = DeleteObject(hbm_mask);
    hicon
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Re-add tray icon automatically if Windows Explorer restarts.
    let readd = TRAY_RT.with(|cell| {
        let Ok(borrow) = cell.try_borrow() else {
            return None;
        };
        let rt = borrow.as_ref()?;
        if rt.taskbar_created_msg != 0 && msg == rt.taskbar_created_msg {
            Some((rt.hwnd, rt.hicon, rt.last_tooltip.clone()))
        } else {
            None
        }
    });
    if let Some((h, icon, tip)) = readd {
        add_notify_icon(h, icon, &tip);
        return LRESULT(0);
    }

    if msg == WM_TRAYICON {
        let ev = (lparam.0 & 0xFFFF) as u32;
        if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
            TRAY_RT.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut() {
                    if let Some(rt) = borrow.as_mut() {
                        rt.pending_actions.push(TrayAction::OpenSettings);
                    }
                }
            });
            return LRESULT(0);
        }
        if ev == WM_RBUTTONUP {
            let snapshot = TRAY_RT.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|rt| rt.menu_state.clone()))
            });
            if let Some(state) = snapshot {
                if let Some(action) = show_context_menu(hwnd, &state) {
                    TRAY_RT.with(|cell| {
                        if let Ok(mut borrow) = cell.try_borrow_mut() {
                            if let Some(rt) = borrow.as_mut() {
                                rt.pending_actions.push(action);
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn show_context_menu(hwnd: HWND, state: &TrayMenuState) -> Option<TrayAction> {
    let menu = CreatePopupMenu().ok()?;

    let append_item = |flags, id: usize, text: &str| {
        let w = to_wide_null(text);
        let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
    };

    append_item(MF_STRING | MF_GRAYED, IDM_STATUS, &state.status_line);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    append_item(MF_STRING, IDM_SETTINGS, "Postal Pro Settings...");
    let _ = SetMenuDefaultItem(menu, IDM_SETTINGS as u32, 0);
    append_item(MF_STRING, IDM_CHECK_UPDATES, "Check for Updates...");

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    append_item(
        MF_STRING | if state.enabled { MF_CHECKED } else { MF_UNCHECKED },
        IDM_TOGGLE_ENABLED,
        "Enable PostalMate Integration",
    );
    append_item(
        MF_STRING
            | if state.show_dropoff_hud {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        IDM_TOGGLE_HUD,
        "Show Drop-Off Overlay Bar",
    );
    append_item(
        MF_STRING
            | if state.show_dropoff_qr_alias {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        IDM_TOGGLE_DROPOFF_QR_ALIAS,
        "Show 'Amazon/UPS QR Codes' Button",
    );
    append_item(
        MF_STRING
            | if state.show_quick_dropoff {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        IDM_TOGGLE_QUICK_DROPOFF,
        "Show Mid-Shipment Drop-Off Button",
    );
    append_item(
        MF_STRING
            | if state.auto_skip_email {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        IDM_TOGGLE_SKIP_EMAIL,
        "Auto-Skip Receipt Options Popup",
    );
    append_item(
        MF_STRING
            | if state.show_pmtools_check_all {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        IDM_TOGGLE_PMTOOLS_CHECK_ALL,
        "Show PMTools PIMMS Check All Button",
    );
    append_item(MF_STRING, IDM_RESET_POSITIONS, "Reset Overlay Positions");

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append_item(MF_STRING, IDM_OPEN_LOG, "Open Diagnostic Log");
    append_item(MF_STRING, IDM_EXIT, "Exit Postal Pro");

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // Required by Windows Shell so clicking outside dismisses the popup menu cleanly.
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    )
    .0 as usize;
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);

    match cmd {
        IDM_SETTINGS => Some(TrayAction::OpenSettings),
        IDM_CHECK_UPDATES => Some(TrayAction::CheckUpdates),
        IDM_TOGGLE_ENABLED => Some(TrayAction::ToggleEnabled),
        IDM_TOGGLE_HUD => Some(TrayAction::ToggleHud),
        IDM_TOGGLE_DROPOFF_QR_ALIAS => Some(TrayAction::ToggleDropOffQrAlias),
        IDM_TOGGLE_QUICK_DROPOFF => Some(TrayAction::ToggleQuickDropOff),
        IDM_TOGGLE_SKIP_EMAIL => Some(TrayAction::ToggleSkipEmail),
        IDM_TOGGLE_PMTOOLS_CHECK_ALL => Some(TrayAction::TogglePmToolsCheckAll),
        IDM_RESET_POSITIONS => Some(TrayAction::ResetOverlayPositions),
        IDM_OPEN_LOG => Some(TrayAction::OpenLog),
        IDM_EXIT => Some(TrayAction::Exit),
        _ => None,
    }
}
