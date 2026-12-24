//! Native Win32 GDI `WS_EX_NOACTIVATE` **"Amazon/UPS QR Codes"** alias button placed
//! directly above PostalMate's built-in `"Print QR code label"` button on `TFormDropOff`.
//!
//! Opens QR Hub on click without stealing focus from PostalMate's tracking scan box,
//! auto-hides whenever Drop-Off closes, a modal opens, or PostalMate loses focus, and
//! supports dragging (> 5 px) to fine-tune placement with saved offsets.

use std::cell::RefCell;
use std::mem::zeroed;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetTextExtentPoint32W, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT,
    DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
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
pub const QR_ALIAS_DEFAULT_WIDTH: i32 = 262;
pub const QR_ALIAS_DEFAULT_HEIGHT: i32 = 36;
pub const QR_ALIAS_GAP_ABOVE: i32 = 6;
pub const QR_ALIAS_BUTTON_TEXT: &str = "Amazon/UPS QR Codes";

/// Computes `(x, y, w, h)` to dock the **"Amazon/UPS QR Codes"** alias button flush
/// directly above PostalMate's built-in `"Print QR code label"` button.
pub fn bounds_above_qr_button(
    qr_rect: RECT,
    offset_x: i32,
    offset_y: i32,
) -> Option<(i32, i32, i32, i32)> {
    let qr_w = qr_rect.right - qr_rect.left;
    let qr_h = qr_rect.bottom - qr_rect.top;
    if qr_w < 80 || qr_h < 20 {
        return None;
    }
    let w = qr_w.clamp(200, 360);
    let h = qr_h.clamp(32, 48);
    let x = qr_rect.left + offset_x;
    let y = qr_rect.top - h - QR_ALIAS_GAP_ABOVE + offset_y;
    Some((x, y, w, h))
}

struct QrAliasBtnRuntime {
    hwnd: HWND,
    visible: bool,
    bounds: RECT,
    rgn_size: (i32, i32),
    hovered: bool,
    mouse_down: bool,
    dragging: bool,
    tracking_mouse: bool,
    mouse_down_pt: POINT,
    drag_last_pt: POINT,
    pending_click: bool,
    pending_drag_delta: (i32, i32),
    font_label: HFONT,
}

thread_local! {
    static QR_ALIAS_BTN_RT: RefCell<Option<QrAliasBtnRuntime>> = const { RefCell::new(None) };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

unsafe fn apply_rounded_region(hwnd: HWND, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, 8, 8);
    if !rgn.is_invalid() {
        // SetWindowRgn takes ownership of `rgn` on success (non-zero).
        if SetWindowRgn(hwnd, rgn, true) == 0 {
            let _ = DeleteObject(rgn);
        }
    }
}

pub fn hide_qr_alias_btn() {
    let to_hide = QR_ALIAS_BTN_RT.with(|cell| {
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

pub fn update_qr_alias_btn(x: i32, y: i32, w: i32, h: i32) {
    enum Op {
        None,
        MoveAndShow {
            hwnd: HWND,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            update_rgn: bool,
        },
    }

    let op = QR_ALIAS_BTN_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return Op::None;
        };
        let Some(rt) = borrow.as_mut() else {
            return Op::None;
        };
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
        let bw = rt.bounds.right - rt.bounds.left;
        let bh = rt.bounds.bottom - rt.bounds.top;
        let update_rgn = rt.rgn_size != (bw, bh);
        if update_rgn {
            rt.rgn_size = (bw, bh);
        }
        if !rt.visible || moved {
            rt.visible = true;
            Op::MoveAndShow {
                hwnd: rt.hwnd,
                x: rt.bounds.left,
                y: rt.bounds.top,
                w: bw,
                h: bh,
                update_rgn,
            }
        } else {
            Op::None
        }
    });

    if let Op::MoveAndShow {
        hwnd,
        x: bx,
        y: by,
        w: bw,
        h: bh,
        update_rgn,
    } = op
    {
        unsafe {
            if update_rgn {
                apply_rounded_region(hwnd, bw, bh);
            }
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

pub struct QrAliasButtonWindow {
    hwnd: HWND,
}

impl QrAliasButtonWindow {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("PostalProDropOffQrAliasBtnClass");
        let title = to_wide_null("Amazon/UPS QR Codes");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(qr_alias_btn_wnd_proc),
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
                QR_ALIAS_DEFAULT_WIDTH,
                QR_ALIAS_DEFAULT_HEIGHT,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            apply_rounded_region(hwnd, QR_ALIAS_DEFAULT_WIDTH, QR_ALIAS_DEFAULT_HEIGHT);
            let font_label = create_ui_font(-14, FW_BOLD.0 as i32);

            let rt = QrAliasBtnRuntime {
                hwnd,
                visible: false,
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: QR_ALIAS_DEFAULT_WIDTH,
                    bottom: QR_ALIAS_DEFAULT_HEIGHT,
                },
                rgn_size: (QR_ALIAS_DEFAULT_WIDTH, QR_ALIAS_DEFAULT_HEIGHT),
                hovered: false,
                mouse_down: false,
                dragging: false,
                tracking_mouse: false,
                mouse_down_pt: POINT::default(),
                drag_last_pt: POINT::default(),
                pending_click: false,
                pending_drag_delta: (0, 0),
                font_label,
            };

            QR_ALIAS_BTN_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn take_events(&self) -> (bool, (i32, i32)) {
        QR_ALIAS_BTN_RT.with(|cell| {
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

impl Drop for QrAliasButtonWindow {
    fn drop(&mut self) {
        let taken =
            QR_ALIAS_BTN_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let _ = DestroyWindow(rt.hwnd);
                let _ = DeleteObject(rt.font_label);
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

unsafe extern "system" fn qr_alias_btn_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let dragging = QR_ALIAS_BTN_RT.with(|cell| {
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

            QR_ALIAS_BTN_RT.with(|cell| {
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
                let (bw, bh) = QR_ALIAS_BTN_RT.with(|cell| {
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
                        .unwrap_or((QR_ALIAS_DEFAULT_WIDTH, QR_ALIAS_DEFAULT_HEIGHT))
                });
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, bx, by, bw, bh, SWP_NOACTIVATE);
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = QR_ALIAS_BTN_RT.with(|cell| {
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
            QR_ALIAS_BTN_RT.with(|cell| {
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
            QR_ALIAS_BTN_RT.with(|cell| {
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

                QR_ALIAS_BTN_RT.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(rt) = borrow.as_ref() {
                            paint_qr_alias_btn(mem_dc, rt, w, h);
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

unsafe fn paint_mini_qr_icon(
    dc: windows::Win32::Graphics::Gdi::HDC,
    ox: i32,
    oy: i32,
    color: u32,
) {
    // 7x7 crisp QR pattern at 2px per module (14x14 px total):
    // three 3x3 finder rings + bottom-right data modules.
    const PATTERN: [u8; 7] = [
        0b1110111,
        0b1010101,
        0b1110111,
        0b0000000,
        0b1110101,
        0b1010010,
        0b1110101,
    ];
    let brush = CreateSolidBrush(COLORREF(color));
    for (row, &bits) in PATTERN.iter().enumerate() {
        for col in 0..7 {
            if (bits & (1 << (6 - col))) != 0 {
                let r = RECT {
                    left: ox + (col as i32) * 2,
                    top: oy + (row as i32) * 2,
                    right: ox + (col as i32) * 2 + 2,
                    bottom: oy + (row as i32) * 2 + 2,
                };
                FillRect(dc, &r, brush);
            }
        }
    }
    let _ = DeleteObject(brush);
}

unsafe fn paint_qr_alias_btn(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rt: &QrAliasBtnRuntime,
    w: i32,
    h: i32,
) {
    let (fill_col, border_col) = if rt.mouse_down && !rt.dragging {
        (rgb(0, 34, 82), rgb(0, 22, 56))
    } else if rt.hovered {
        (rgb(0, 68, 152), rgb(0, 47, 108))
    } else {
        (rgb(0, 47, 108), rgb(0, 32, 78))
    };

    // Base fill matches the button fill so clipped rounded corners have zero halo artifacts.
    let fill_brush = CreateSolidBrush(COLORREF(fill_col));
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(dc, &full, fill_brush);

    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(border_col));
    let op = SelectObject(dc, border_pen);
    let ob = SelectObject(dc, fill_brush);
    let _ = RoundRect(dc, 0, 0, w, h, 8, 8);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(fill_brush);
    let _ = DeleteObject(border_pen);

    SetBkMode(dc, TRANSPARENT);
    let old_font = SelectObject(dc, rt.font_label);
    SetTextColor(dc, COLORREF(rgb(255, 255, 255)));

    let mut label_w = to_wide_null(QR_ALIAS_BUTTON_TEXT);
    let label_n = label_w.len().saturating_sub(1);

    let mut text_sz = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &label_w[..label_n], &mut text_sz);

    const ICON_SIZE: i32 = 14;
    const ICON_GAP: i32 = 9;
    let total_w = ICON_SIZE + ICON_GAP + text_sz.cx;
    let start_x = ((w - total_w) / 2).max(10);

    let icon_y = (h - ICON_SIZE) / 2;
    paint_mini_qr_icon(dc, start_x, icon_y, rgb(241, 245, 249));

    let mut text_rc = RECT {
        left: start_x + ICON_SIZE + ICON_GAP,
        top: 0,
        right: (w - 8).max(start_x + ICON_SIZE + ICON_GAP + 10),
        bottom: h,
    };
    let _ = DrawTextW(
        dc,
        &mut label_w[..label_n],
        &mut text_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(dc, old_font);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_dock_flush_above_postalmate_qr_button() {
        // Measured geometry of PostalMate's "Print QR code label" TBitBtn (SPEC.md §2.2).
        let qr_rect = RECT {
            left: 674,
            top: 220,
            right: 674 + 262,
            bottom: 220 + 36,
        };
        assert_eq!(
            bounds_above_qr_button(qr_rect, 0, 0),
            Some((674, 220 - 36 - QR_ALIAS_GAP_ABOVE, 262, 36))
        );
        assert_eq!(
            bounds_above_qr_button(qr_rect, 10, -4),
            Some((684, 220 - 36 - QR_ALIAS_GAP_ABOVE - 4, 262, 36))
        );

        let degenerate = RECT {
            left: 0,
            top: 0,
            right: 20,
            bottom: 10,
        };
        assert_eq!(bounds_above_qr_button(degenerate, 0, 0), None);
    }

    #[test]
    fn qr_alias_btn_show_paint_and_hide_does_not_panic() {
        let btn = QrAliasButtonWindow::create().expect("QrAliasButtonWindow::create should succeed");
        update_qr_alias_btn(-2000, -2000, 262, 36);
        update_qr_alias_btn(-2000, -2000, 280, 40);
        hide_qr_alias_btn();
        drop(btn);
    }
}
