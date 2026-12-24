//! Native Win32 GDI `WS_EX_NOACTIVATE` **"Check All"** button docked cleanly above the
//! package grid on PMTools's PIMMS **Package Check Out** tab.
//!
//! Never steals focus from PMTools's package tag scan box, supports dragging (> 5 px) to
//! reposition with saved offsets, and shows live progress & completion feedback for both
//! small pickups (e.g., 6 packages) and large 100+ package boxholders.

use std::cell::RefCell;
use std::mem::zeroed;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    LineTo, MoveToEx, RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, FF_SWISS, FW_BOLD, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, LoadCursorW,
    RegisterClassExW, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_HAND, IDC_SIZEALL, MA_NOACTIVATE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::wide::to_wide_null;

const WM_MOUSELEAVE: u32 = 0x02A3;
pub const PMTOOLS_BTN_WIDTH: i32 = 164;
pub const PMTOOLS_BTN_HEIGHT: i32 = 59;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckAllVisual {
    Ready { pending_count: Option<usize> },
    Working { done: usize, total: usize },
    Done { checked_total: usize },
    Error(String),
}

impl Default for CheckAllVisual {
    fn default() -> Self {
        Self::Ready {
            pending_count: None,
        }
    }
}

struct PmToolsBtnRuntime {
    hwnd: HWND,
    visible: bool,
    bounds: RECT,
    visual: CheckAllVisual,
    hovered: bool,
    mouse_down: bool,
    dragging: bool,
    tracking_mouse: bool,
    mouse_down_pt: POINT,
    drag_last_pt: POINT,
    pending_click: bool,
    pending_drag_delta: (i32, i32),
    font_label: HFONT,
    font_sub: HFONT,
}

thread_local! {
    static PMTOOLS_BTN_RT: RefCell<Option<PmToolsBtnRuntime>> = const { RefCell::new(None) };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn hide_pmtools_check_all_btn() {
    let to_hide = PMTOOLS_BTN_RT.with(|cell| {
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

pub fn update_pmtools_check_all_btn(x: i32, y: i32, w: i32, h: i32, visual: CheckAllVisual) {
    enum Op {
        None,
        Repaint(HWND),
        MoveAndShow(HWND, i32, i32, i32, i32),
    }

    let op = PMTOOLS_BTN_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return Op::None;
        };
        let Some(rt) = borrow.as_mut() else {
            return Op::None;
        };
        let visual_changed = rt.visual != visual;
        if visual_changed {
            rt.visual = visual;
        }
        let cur_w = rt.bounds.right - rt.bounds.left;
        let cur_h = rt.bounds.bottom - rt.bounds.top;
        let moved =
            !rt.dragging && (rt.bounds.left != x || rt.bounds.top != y || cur_w != w || cur_h != h);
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
            Op::MoveAndShow(
                rt.hwnd,
                rt.bounds.left,
                rt.bounds.top,
                rt.bounds.right - rt.bounds.left,
                rt.bounds.bottom - rt.bounds.top,
            )
        } else if visual_changed {
            Op::Repaint(rt.hwnd)
        } else {
            Op::None
        }
    });

    match op {
        Op::None => {}
        Op::Repaint(h) => unsafe {
            let _ = InvalidateRect(h, None, false);
        },
        Op::MoveAndShow(hwnd, bx, by, bw, bh) => unsafe {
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
        },
    }
}

pub struct PmToolsCheckAllWindow {
    hwnd: HWND,
}

impl PmToolsCheckAllWindow {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("PostalProPmToolsCheckAllClass");
        let title = to_wide_null("Postal Pro Check All");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(pmtools_btn_wnd_proc),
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
                PMTOOLS_BTN_WIDTH,
                PMTOOLS_BTN_HEIGHT,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let font_label = create_ui_font(-15, FW_BOLD.0 as i32);
            let font_sub = create_ui_font(-11, FW_NORMAL.0 as i32);

            let rt = PmToolsBtnRuntime {
                hwnd,
                visible: false,
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: PMTOOLS_BTN_WIDTH,
                    bottom: PMTOOLS_BTN_HEIGHT,
                },
                visual: CheckAllVisual::default(),
                hovered: false,
                mouse_down: false,
                dragging: false,
                tracking_mouse: false,
                mouse_down_pt: POINT::default(),
                drag_last_pt: POINT::default(),
                pending_click: false,
                pending_drag_delta: (0, 0),
                font_label,
                font_sub,
            };

            PMTOOLS_BTN_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn take_events(&self) -> (bool, (i32, i32)) {
        PMTOOLS_BTN_RT.with(|cell| {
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

impl Drop for PmToolsCheckAllWindow {
    fn drop(&mut self) {
        let taken =
            PMTOOLS_BTN_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let _ = DestroyWindow(rt.hwnd);
                let _ = DeleteObject(rt.font_label);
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

unsafe extern "system" fn pmtools_btn_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let dragging = PMTOOLS_BTN_RT.with(|cell| {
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

            PMTOOLS_BTN_RT.with(|cell| {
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
                let (bw, bh) = PMTOOLS_BTN_RT.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|b| {
                            b.as_ref().map(|rt| {
                                (
                                    rt.bounds.right - rt.bounds.left,
                                    rt.bounds.bottom - rt.bounds.top,
                                )
                            })
                        })
                        .unwrap_or((PMTOOLS_BTN_WIDTH, PMTOOLS_BTN_HEIGHT))
                });
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, bx, by, bw, bh, SWP_NOACTIVATE);
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = PMTOOLS_BTN_RT.with(|cell| {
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
            PMTOOLS_BTN_RT.with(|cell| {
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
            PMTOOLS_BTN_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(rt) = borrow.as_mut() {
                    if rt.mouse_down {
                        was_down = true;
                        let was_drag = rt.dragging;
                        let w = rt.bounds.right - rt.bounds.left;
                        let h = rt.bounds.bottom - rt.bounds.top;
                        let inside = (0..w).contains(&lx) && (0..h).contains(&ly);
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

                PMTOOLS_BTN_RT.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(rt) = borrow.as_ref() {
                            paint_check_all_btn(mem_dc, rt, w, h);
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

unsafe fn paint_check_all_btn(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rt: &PmToolsBtnRuntime,
    w: i32,
    h: i32,
) {
    // Match PMTools WinForms TabPage light-gray background (#F0F0F0) around rounded corners.
    let bg_brush = CreateSolidBrush(COLORREF(rgb(240, 240, 240)));
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(dc, &full, bg_brush);
    let _ = DeleteObject(bg_brush);

    let (fill_col, border_col, show_checkbox_icon, label_text, sub_text) = match &rt.visual {
        CheckAllVisual::Ready { pending_count } => {
            let is_empty = *pending_count == Some(0);
            let (fill, border) = if is_empty {
                if rt.hovered {
                    (rgb(112, 124, 140), rgb(92, 104, 120))
                } else {
                    (rgb(130, 140, 155), rgb(110, 120, 136))
                }
            } else if rt.mouse_down && !rt.dragging {
                (rgb(0, 34, 82), rgb(0, 24, 60))
            } else if rt.hovered {
                (rgb(0, 68, 152), rgb(0, 47, 108))
            } else {
                (rgb(0, 47, 108), rgb(0, 34, 82))
            };
            let sub = match pending_count {
                Some(0) => "No pending items".to_string(),
                Some(1) => "1 package".to_string(),
                Some(n) => format!("{n} packages"),
                None => "All pending".to_string(),
            };
            (fill, border, true, "Check All".to_string(), sub)
        }
        CheckAllVisual::Working { done, total } => {
            let sub = if *total > 0 {
                format!("{done} of {total}")
            } else {
                "Please wait...".to_string()
            };
            (
                rgb(30, 96, 170),
                rgb(22, 74, 134),
                false,
                "Checking...".to_string(),
                sub,
            )
        }
        CheckAllVisual::Done { checked_total } => {
            let (title, sub) = if *checked_total > 0 {
                (
                    format!("Checked {checked_total}!"),
                    "Ready to release".to_string(),
                )
            } else {
                ("No Packages".to_string(), "Nothing to check".to_string())
            };
            (rgb(14, 138, 78), rgb(10, 108, 60), true, title, sub)
        }
        CheckAllVisual::Error(msg) => (
            rgb(185, 34, 46),
            rgb(142, 24, 34),
            false,
            "Check All Failed".to_string(),
            msg.clone(),
        ),
    };

    let fill_brush = CreateSolidBrush(COLORREF(fill_col));
    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(border_col));
    let op = SelectObject(dc, border_pen);
    let ob = SelectObject(dc, fill_brush);
    let _ = RoundRect(dc, 1, 1, w - 1, h - 1, 8, 8);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(fill_brush);
    let _ = DeleteObject(border_pen);

    SetBkMode(dc, TRANSPARENT);
    let mid_y = h / 2 + 2;

    let mut title_w = to_wide_null(&label_text);
    let title_n = title_w.len().saturating_sub(1);
    let mut sub_w = to_wide_null(&sub_text);
    let sub_n = sub_w.len().saturating_sub(1);

    let old_font = SelectObject(dc, rt.font_label);

    if show_checkbox_icon {
        // Crisp 18x18 white checkbox outline + checkmark on the left
        let bx = 18;
        let by = (h - 18) / 2;
        let box_pen = CreatePen(PS_SOLID, 2, COLORREF(rgb(235, 244, 255)));
        let box_brush = CreateSolidBrush(COLORREF(fill_col));
        let op = SelectObject(dc, box_pen);
        let ob = SelectObject(dc, box_brush);
        let _ = RoundRect(dc, bx, by, bx + 18, by + 18, 4, 4);
        SelectObject(dc, op);
        SelectObject(dc, ob);
        let _ = DeleteObject(box_pen);
        let _ = DeleteObject(box_brush);

        let chk_pen = CreatePen(PS_SOLID, 2, COLORREF(rgb(255, 255, 255)));
        let op = SelectObject(dc, chk_pen);
        let _ = MoveToEx(dc, bx + 4, by + 9, None);
        let _ = LineTo(dc, bx + 8, by + 13);
        let _ = LineTo(dc, bx + 14, by + 5);
        SelectObject(dc, op);
        let _ = DeleteObject(chk_pen);

        let text_left = bx + 26;
        SetTextColor(dc, COLORREF(rgb(255, 255, 255)));
        let mut top_rc = RECT {
            left: text_left,
            top: (h / 2) - 21,
            right: w - 10,
            bottom: mid_y,
        };
        let _ = DrawTextW(
            dc,
            &mut title_w[..title_n],
            &mut top_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        SelectObject(dc, rt.font_sub);
        SetTextColor(dc, COLORREF(rgb(206, 224, 248)));
        let mut bot_rc = RECT {
            left: text_left,
            top: mid_y - 1,
            right: w - 10,
            bottom: (h / 2) + 21,
        };
        let _ = DrawTextW(
            dc,
            &mut sub_w[..sub_n],
            &mut bot_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    } else {
        SetTextColor(dc, COLORREF(rgb(255, 255, 255)));
        let mut top_rc = RECT {
            left: 8,
            top: (h / 2) - 21,
            right: w - 8,
            bottom: mid_y,
        };
        let _ = DrawTextW(
            dc,
            &mut title_w[..title_n],
            &mut top_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        SelectObject(dc, rt.font_sub);
        SetTextColor(dc, COLORREF(rgb(220, 234, 252)));
        let mut bot_rc = RECT {
            left: 8,
            top: mid_y - 1,
            right: w - 8,
            bottom: (h / 2) + 21,
        };
        let _ = DrawTextW(
            dc,
            &mut sub_w[..sub_n],
            &mut bot_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    SelectObject(dc, old_font);
}
