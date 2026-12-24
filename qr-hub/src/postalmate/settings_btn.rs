//! Native Win32 GDI `WS_EX_NOACTIVATE` button placed in the open white space below the
//! 5 pre-existing buttons on PostalMate's `TFormMainShip` → "Other Activities" tab so
//! staff can open Postal Pro Settings without cluttering daily counter screens.

use std::cell::RefCell;
use std::mem::zeroed;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    FF_SWISS, FW_BOLD, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, RegisterClassExW,
    SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::wide::to_wide_null;

const WM_MOUSELEAVE: u32 = 0x02A3;
pub const SETTINGS_BTN_WIDTH: i32 = 289;
pub const SETTINGS_BTN_HEIGHT: i32 = 88;

struct SettingsBtnRuntime {
    hwnd: HWND,
    visible: bool,
    bounds: RECT,
    hovered: bool,
    mouse_down: bool,
    tracking_mouse: bool,
    pending_click: bool,
    font_title: HFONT,
    font_sub: HFONT,
}

thread_local! {
    static SETTINGS_BTN_RT: RefCell<Option<SettingsBtnRuntime>> = const { RefCell::new(None) };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn hide_settings_btn() {
    let to_hide = SETTINGS_BTN_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        let rt = borrow.as_mut()?;
        if rt.visible {
            rt.visible = false;
            rt.hovered = false;
            rt.mouse_down = false;
            Some(rt.hwnd)
        } else {
            None
        }
    });
    if let Some(h) = to_hide {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

pub fn update_settings_btn(x: i32, y: i32, w: i32, h: i32) {
    enum Op {
        None,
        MoveAndShow(HWND, i32, i32, i32, i32),
    }

    let op = SETTINGS_BTN_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return Op::None;
        };
        let Some(rt) = borrow.as_mut() else {
            return Op::None;
        };
        let moved = rt.bounds.left != x
            || rt.bounds.top != y
            || (rt.bounds.right - rt.bounds.left) != w
            || (rt.bounds.bottom - rt.bounds.top) != h;
        if moved {
            rt.bounds = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
        }
        if !rt.visible || moved {
            rt.visible = true;
            Op::MoveAndShow(rt.hwnd, x, y, w, h)
        } else {
            Op::None
        }
    });

    if let Op::MoveAndShow(hwnd, bx, by, bw, bh) = op {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                bx,
                by,
                bw,
                bh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

pub struct SettingsButtonWindow {
    hwnd: HWND,
}

impl SettingsButtonWindow {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("PostalProSettingsBtnClass");
        let title = to_wide_null("Postal Pro Settings Button");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(settings_btn_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..zeroed()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                SETTINGS_BTN_WIDTH,
                SETTINGS_BTN_HEIGHT,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let font_title = create_ui_font(-16, FW_BOLD.0 as i32);
            let font_sub = create_ui_font(-12, FW_NORMAL.0 as i32);

            let rt = SettingsBtnRuntime {
                hwnd,
                visible: false,
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: SETTINGS_BTN_WIDTH,
                    bottom: SETTINGS_BTN_HEIGHT,
                },
                hovered: false,
                mouse_down: false,
                tracking_mouse: false,
                pending_click: false,
                font_title,
                font_sub,
            };

            SETTINGS_BTN_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn take_clicked(&self) -> bool {
        SETTINGS_BTN_RT.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(rt) = borrow.as_mut() else {
                return false;
            };
            let clicked = rt.pending_click;
            rt.pending_click = false;
            clicked
        })
    }
}

impl Drop for SettingsButtonWindow {
    fn drop(&mut self) {
        let taken =
            SETTINGS_BTN_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let _ = DestroyWindow(rt.hwnd);
                let _ = DeleteObject(rt.font_title);
                let _ = DeleteObject(rt.font_sub);
            }
        }
    }
}

fn create_ui_font(height: i32, weight: i32) -> HFONT {
    let face = to_wide_null("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

unsafe extern "system" fn settings_btn_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let mut need_invalidate = false;
            SETTINGS_BTN_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    if !rt.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        rt.tracking_mouse = true;
                    }
                    if !rt.hovered {
                        rt.hovered = true;
                        need_invalidate = true;
                    }
                }
            });
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = SETTINGS_BTN_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(rt) = borrow.as_mut() {
                    rt.tracking_mouse = false;
                    rt.hovered = false;
                    rt.mouse_down = false;
                    true
                } else {
                    false
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut need_capture = false;
            SETTINGS_BTN_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    rt.mouse_down = true;
                    need_capture = true;
                }
            });
            if need_capture {
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as i32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut was_down = false;
            SETTINGS_BTN_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    if rt.mouse_down {
                        was_down = true;
                        rt.mouse_down = false;
                        let w = rt.bounds.right - rt.bounds.left;
                        let h = rt.bounds.bottom - rt.bounds.top;
                        if (0..w).contains(&lx) && (0..h).contains(&ly) {
                            rt.pending_click = true;
                        }
                    }
                }
            });
            if was_down {
                let _ = ReleaseCapture();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;

            if w > 0 && h > 0 {
                let mem_dc = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, w, h);
                let old_bmp = SelectObject(mem_dc, bmp);

                SETTINGS_BTN_RT.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(rt) = borrow.as_ref() {
                            paint_settings_btn(mem_dc, rt, w, h);
                        }
                    }
                });

                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(mem_dc);
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_settings_btn(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rt: &SettingsBtnRuntime,
    w: i32,
    h: i32,
) {
    // Match PostalMate's white page background cleanly around the rounded button corners.
    let page_bg = CreateSolidBrush(COLORREF(rgb(255, 255, 255)));
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(dc, &full, page_bg);
    let _ = DeleteObject(page_bg);

    let (fill_col, border_col) = if rt.mouse_down {
        (rgb(0, 34, 82), rgb(0, 28, 68))
    } else if rt.hovered {
        (rgb(0, 62, 138), rgb(0, 47, 108))
    } else {
        (rgb(0, 47, 108), rgb(0, 36, 84))
    };

    let fill_brush = CreateSolidBrush(COLORREF(fill_col));
    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(border_col));
    let op = SelectObject(dc, border_pen);
    let ob = SelectObject(dc, fill_brush);
    let _ = RoundRect(dc, 1, 1, w - 1, h - 1, 10, 10);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(fill_brush);
    let _ = DeleteObject(border_pen);

    // Left circular accent icon badge (crisp gear-style ring + center dot)
    let cx = 36;
    let cy = h / 2;
    let badge_r = 18;
    let badge_bg = CreateSolidBrush(COLORREF(rgb(22, 78, 148)));
    let badge_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(76, 130, 198)));
    let op = SelectObject(dc, badge_pen);
    let ob = SelectObject(dc, badge_bg);
    let _ = Ellipse(dc, cx - badge_r, cy - badge_r, cx + badge_r, cy + badge_r);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(badge_bg);
    let _ = DeleteObject(badge_pen);

    // White gear ring + brand-red center pip
    let ring_pen = CreatePen(PS_SOLID, 3, COLORREF(rgb(241, 245, 249)));
    let ring_brush = CreateSolidBrush(COLORREF(rgb(22, 78, 148)));
    let op = SelectObject(dc, ring_pen);
    let ob = SelectObject(dc, ring_brush);
    let _ = Ellipse(dc, cx - 8, cy - 8, cx + 8, cy + 8);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(ring_pen);
    let _ = DeleteObject(ring_brush);

    let pip_brush = CreateSolidBrush(COLORREF(rgb(209, 18, 38)));
    let pip_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(209, 18, 38)));
    let op = SelectObject(dc, pip_pen);
    let ob = SelectObject(dc, pip_brush);
    let _ = Ellipse(dc, cx - 3, cy - 3, cx + 3, cy + 3);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(pip_brush);
    let _ = DeleteObject(pip_pen);

    // Title & subtitle text
    SetBkMode(dc, TRANSPARENT);
    let text_left = 64;
    let mid_y = h / 2 + 2;

    let f0 = SelectObject(dc, rt.font_title);
    SetTextColor(dc, COLORREF(rgb(255, 255, 255)));
    let mut top_r = RECT {
        left: text_left,
        top: (h / 2) - 24,
        right: w - 12,
        bottom: mid_y,
    };
    let mut title_w = to_wide_null("Postal Pro Settings");
    let title_n = title_w.len().saturating_sub(1);
    let _ = DrawTextW(
        dc,
        &mut title_w[..title_n],
        &mut top_r,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(dc, rt.font_sub);
    SetTextColor(dc, COLORREF(rgb(198, 218, 245)));
    let mut bot_r = RECT {
        left: text_left,
        top: mid_y - 1,
        right: w - 12,
        bottom: (h / 2) + 24,
    };
    let mut sub_w = to_wide_null("Automations, Shortcuts & QR Hub");
    let sub_n = sub_w.len().saturating_sub(1);
    let _ = DrawTextW(
        dc,
        &mut sub_w[..sub_n],
        &mut bot_r,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(dc, f0);
}
