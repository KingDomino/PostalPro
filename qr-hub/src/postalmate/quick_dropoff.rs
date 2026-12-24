//! Compact, non-activating Win32 GDI floating "Drop-Off" launcher button docked into
//! the empty gray margin of active PostalMate shipping screens so staff can jump into
//! Drop-Off mid-shipment without canceling the current package.

use std::cell::RefCell;
use std::mem::zeroed;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    FF_SWISS, FW_BOLD, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, LoadCursorW,
    RegisterClassExW, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_HAND, IDC_SIZEALL,
    MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::wide::to_wide_null;

const WM_MOUSELEAVE: u32 = 0x02A3;
pub const QUICK_BTN_WIDTH: i32 = 124;
pub const QUICK_BTN_HEIGHT: i32 = 62;

struct QuickRuntime {
    hwnd: HWND,
    visible: bool,
    bounds: RECT,
    hovered: bool,
    mouse_down: bool,
    dragging: bool,
    tracking_mouse: bool,
    mouse_down_pt: POINT,
    drag_last_pt: POINT,
    pending_click: bool,
    pending_drag_delta: (i32, i32),
    font_title: HFONT,
    font_key: HFONT,
}

thread_local! {
    static QUICK_RT: RefCell<Option<QuickRuntime>> = const { RefCell::new(None) };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn hide_quick_dropoff() {
    let to_hide = QUICK_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        let rt = borrow.as_mut()?;
        if rt.visible {
            rt.visible = false;
            rt.hovered = false;
            rt.mouse_down = false;
            rt.dragging = false;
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

pub fn update_quick_dropoff(x: i32, y: i32) {
    enum Op {
        None,
        MoveAndShow(HWND, i32, i32),
    }

    let op = QUICK_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return Op::None;
        };
        let Some(rt) = borrow.as_mut() else {
            return Op::None;
        };
        let moved = !rt.dragging && (rt.bounds.left != x || rt.bounds.top != y);
        if moved {
            rt.bounds = RECT {
                left: x,
                top: y,
                right: x + QUICK_BTN_WIDTH,
                bottom: y + QUICK_BTN_HEIGHT,
            };
        }
        if !rt.visible || moved {
            rt.visible = true;
            Op::MoveAndShow(rt.hwnd, rt.bounds.left, rt.bounds.top)
        } else {
            Op::None
        }
    });

    if let Op::MoveAndShow(h, bx, by) = op {
        unsafe {
            let _ = SetWindowPos(
                h,
                HWND_TOPMOST,
                bx,
                by,
                QUICK_BTN_WIDTH,
                QUICK_BTN_HEIGHT,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(h, None, false);
        }
    }
}

pub struct QuickDropOffWindow {
    hwnd: HWND,
}

impl QuickDropOffWindow {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("PostalProQuickDropOffClass");
        let title = to_wide_null("Postal Pro Drop-Off Launcher");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(quick_wnd_proc),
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
                QUICK_BTN_WIDTH,
                QUICK_BTN_HEIGHT,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let font_title = create_ui_font(-13, FW_BOLD.0 as i32);
            let font_key = create_ui_font(-10, FW_NORMAL.0 as i32);

            let rt = QuickRuntime {
                hwnd,
                visible: false,
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: QUICK_BTN_WIDTH,
                    bottom: QUICK_BTN_HEIGHT,
                },
                hovered: false,
                mouse_down: false,
                dragging: false,
                tracking_mouse: false,
                mouse_down_pt: POINT::default(),
                drag_last_pt: POINT::default(),
                pending_click: false,
                pending_drag_delta: (0, 0),
                font_title,
                font_key,
            };

            QUICK_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn take_events(&self) -> (bool, (i32, i32)) {
        QUICK_RT.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return (false, (0, 0));
            };
            let Some(rt) = borrow.as_mut() else {
                return (false, (0, 0));
            };
            let clicked = rt.pending_click;
            rt.pending_click = false;
            let delta = rt.pending_drag_delta;
            rt.pending_drag_delta = (0, 0);
            (clicked, delta)
        })
    }
}

impl Drop for QuickDropOffWindow {
    fn drop(&mut self) {
        let taken = QUICK_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let _ = DestroyWindow(rt.hwnd);
                let _ = DeleteObject(rt.font_title);
                let _ = DeleteObject(rt.font_key);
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

unsafe extern "system" fn quick_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let dragging = QUICK_RT.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|rt| rt.dragging))
                    .unwrap_or(false)
            });
            let cur_id = if dragging { IDC_SIZEALL } else { IDC_HAND };
            if let Ok(cur) = LoadCursorW(None, cur_id) {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let mut move_pos: Option<(i32, i32)> = None;
            let mut need_invalidate = false;

            QUICK_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(rt) = borrow.as_mut() else {
                    return;
                };

                if rt.mouse_down {
                    let mut cur = POINT::default();
                    if GetCursorPos(&mut cur).is_ok() {
                        if !rt.dragging
                            && ((cur.x - rt.mouse_down_pt.x).abs() > 5
                                || (cur.y - rt.mouse_down_pt.y).abs() > 5)
                        {
                            rt.dragging = true;
                            rt.drag_last_pt = rt.mouse_down_pt;
                            need_invalidate = true;
                        }
                        if rt.dragging {
                            let dx = cur.x - rt.drag_last_pt.x;
                            let dy = cur.y - rt.drag_last_pt.y;
                            if dx != 0 || dy != 0 {
                                rt.drag_last_pt = cur;
                                rt.bounds.left += dx;
                                rt.bounds.right += dx;
                                rt.bounds.top += dy;
                                rt.bounds.bottom += dy;
                                rt.pending_drag_delta.0 += dx;
                                rt.pending_drag_delta.1 += dy;
                                move_pos = Some((rt.bounds.left, rt.bounds.top));
                            }
                        }
                    }
                    return;
                }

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
            });

            if let Some((bx, by)) = move_pos {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    bx,
                    by,
                    QUICK_BTN_WIDTH,
                    QUICK_BTN_HEIGHT,
                    SWP_NOACTIVATE,
                );
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = QUICK_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(rt) = borrow.as_mut() {
                    rt.tracking_mouse = false;
                    rt.hovered = false;
                    if !rt.dragging {
                        rt.mouse_down = false;
                    }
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
            QUICK_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    rt.mouse_down = true;
                    rt.dragging = false;
                    let _ = GetCursorPos(&mut rt.mouse_down_pt);
                    rt.drag_last_pt = rt.mouse_down_pt;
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
            QUICK_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    if rt.mouse_down {
                        was_down = true;
                        let was_drag = rt.dragging;
                        let inside =
                            (0..QUICK_BTN_WIDTH).contains(&lx) && (0..QUICK_BTN_HEIGHT).contains(&ly);
                        rt.mouse_down = false;
                        rt.dragging = false;
                        if !was_drag && inside {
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

                QUICK_RT.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(rt) = borrow.as_ref() {
                            paint_quick_button(mem_dc, rt, w, h);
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

unsafe fn paint_quick_button(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rt: &QuickRuntime,
    w: i32,
    h: i32,
) {
    let bg_brush = CreateSolidBrush(COLORREF(rgb(20, 24, 33)));
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(dc, &full, bg_brush);
    let _ = DeleteObject(bg_brush);

    // Outer frame
    let frame_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(52, 62, 82)));
    let frame_brush = CreateSolidBrush(COLORREF(rgb(20, 24, 33)));
    let op = SelectObject(dc, frame_pen);
    let ob = SelectObject(dc, frame_brush);
    let _ = RoundRect(dc, 0, 0, w, h, 8, 8);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(frame_pen);
    let _ = DeleteObject(frame_brush);

    // Tiny top drag-grip dots
    let dot_brush = CreateSolidBrush(COLORREF(rgb(95, 112, 138)));
    let dot_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(95, 112, 138)));
    let op = SelectObject(dc, dot_pen);
    let ob = SelectObject(dc, dot_brush);
    let start_x = (w - 26) / 2;
    for i in 0..4 {
        let dx = start_x + i * 8;
        let _ = Ellipse(dc, dx, 4, dx + 3, 7);
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(dot_brush);
    let _ = DeleteObject(dot_pen);

    // Inner emerald pill button
    let fill_col = if rt.mouse_down && !rt.dragging {
        rgb(13, 122, 79)
    } else if rt.hovered {
        rgb(20, 175, 114)
    } else {
        rgb(16, 148, 96)
    };
    let pill_brush = CreateSolidBrush(COLORREF(fill_col));
    let pill_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(96, 200, 156)));
    let op = SelectObject(dc, pill_pen);
    let ob = SelectObject(dc, pill_brush);
    let _ = RoundRect(dc, 6, 11, w - 6, h - 6, 10, 10);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(pill_brush);
    let _ = DeleteObject(pill_pen);

    SetBkMode(dc, TRANSPARENT);
    let btn_top = 11;
    let btn_bot = h - 6;
    let mid_y = btn_top + ((btn_bot - btn_top) * 56) / 100;

    let f0 = SelectObject(dc, rt.font_title);
    SetTextColor(dc, COLORREF(rgb(241, 245, 249)));
    let mut top_r = RECT {
        left: 8,
        top: btn_top + 2,
        right: w - 8,
        bottom: mid_y,
    };
    let mut title_w = to_wide_null("Drop-Off");
    let title_n = title_w.len().saturating_sub(1);
    let _ = DrawTextW(
        dc,
        &mut title_w[..title_n],
        &mut top_r,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(dc, rt.font_key);
    SetTextColor(dc, COLORREF(rgb(215, 245, 232)));
    let mut bot_r = RECT {
        left: 8,
        top: mid_y - 2,
        right: w - 8,
        bottom: btn_bot - 2,
    };
    let mut key_w = to_wide_null("Ctrl+Shift+D");
    let key_n = key_w.len().saturating_sub(1);
    let _ = DrawTextW(
        dc,
        &mut key_w[..key_n],
        &mut bot_r,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(dc, f0);
}
