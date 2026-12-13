//! Native Win32 GDI `WS_EX_NOACTIVATE` overlay bar docked seamlessly into
//! PostalMate's Drop-Off (`TFormDropOff`) footer area.
//!
//! Zero OpenGL / winit overhead, zero focus stealing when clicked, and auto-hides
//! whenever Drop-Off closes, a modal opens, or another application takes focus.

use std::cell::RefCell;
use std::mem::zeroed;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, InvalidateRect,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, FF_SWISS, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, LoadCursorW,
    RegisterClassExW, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZEALL,
    MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::wide::to_wide_null;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudAction {
    RecordPrint,
    RecordEmail,
    SummonQrHub,
    PmQr,
    ToggleReceipt,
    Delete,
    FocusScan,
    CarrierMenu,
    ToggleSkipEmail,
    ToggleDropdownFix,
}

#[derive(Debug, Clone)]
pub struct HudState {
    pub record_enabled: bool,
    pub delete_enabled: bool,
    pub no_receipts: bool,
    pub skip_email: bool,
    pub dropdown_fix: bool,
    pub status_text: String,
    pub status_highlight: bool,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            record_enabled: false,
            delete_enabled: false,
            no_receipts: false,
            skip_email: true,
            dropdown_fix: true,
            status_text: "Ready \u{2022} Scan barcode or F3".to_string(),
            status_highlight: false,
        }
    }
}

#[derive(Debug, Clone)]
struct ButtonRect {
    action: HudAction,
    rect: RECT,
    title: String,
    shortcut: String,
    normal_bg: u32,
    hover_bg: u32,
    enabled: bool,
    compact: bool,
}

struct HudRuntime {
    hwnd: HWND,
    visible: bool,
    bounds: RECT,
    state: HudState,
    buttons: Vec<ButtonRect>,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    tracking_mouse: bool,
    dragging: bool,
    drag_last_pt: POINT,
    pending_actions: Vec<HudAction>,
    pending_drag_delta: (i32, i32),
    font_title: HFONT,
    font_key: HFONT,
    font_compact: HFONT,
    font_status: HFONT,
}

thread_local! {
    static HUD_RT: RefCell<Option<HudRuntime>> = const { RefCell::new(None) };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn hide_hud() {
    let to_hide = HUD_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        let rt = borrow.as_mut()?;
        if rt.visible {
            rt.visible = false;
            rt.hovered_idx = None;
            rt.pressed_idx = None;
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

pub fn update_hud(x: i32, y: i32, w: i32, h: i32, new_state: HudState) {
    enum Op {
        None,
        MoveAndShow(HWND, i32, i32, i32, i32),
        ShowAndPaint(HWND, i32, i32, i32, i32),
        PaintOnly(HWND),
    }

    let op = HUD_RT.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return Op::None;
        };
        let Some(rt) = borrow.as_mut() else {
            return Op::None;
        };

        let state_changed = rt.state.record_enabled != new_state.record_enabled
            || rt.state.delete_enabled != new_state.delete_enabled
            || rt.state.no_receipts != new_state.no_receipts
            || rt.state.skip_email != new_state.skip_email
            || rt.state.dropdown_fix != new_state.dropdown_fix
            || rt.state.status_text != new_state.status_text
            || rt.state.status_highlight != new_state.status_highlight;

        rt.state = new_state;

        let moved_or_resized = !rt.dragging
            && (rt.bounds.left != x
                || rt.bounds.top != y
                || (rt.bounds.right - rt.bounds.left) != w
                || (rt.bounds.bottom - rt.bounds.top) != h);

        if moved_or_resized {
            rt.bounds = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            rebuild_buttons(rt, w, h);
            rt.visible = true;
            Op::MoveAndShow(rt.hwnd, x, y, w, h)
        } else {
            let mut need_paint = false;
            if state_changed {
                let cur_w = rt.bounds.right - rt.bounds.left;
                let cur_h = rt.bounds.bottom - rt.bounds.top;
                rebuild_buttons(rt, cur_w, cur_h);
                need_paint = true;
            }
            if !rt.visible {
                rt.visible = true;
                Op::ShowAndPaint(
                    rt.hwnd,
                    rt.bounds.left,
                    rt.bounds.top,
                    rt.bounds.right - rt.bounds.left,
                    rt.bounds.bottom - rt.bounds.top,
                )
            } else if need_paint {
                Op::PaintOnly(rt.hwnd)
            } else {
                Op::None
            }
        }
    });

    unsafe {
        match op {
            Op::None => {}
            Op::MoveAndShow(hwnd, bx, by, bw, bh) | Op::ShowAndPaint(hwnd, bx, by, bw, bh) => {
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
            Op::PaintOnly(hwnd) => {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
}

pub struct HudWindow {
    hwnd: HWND,
}

impl HudWindow {
    pub fn create() -> Option<Self> {
        let class_name = to_wide_null("QRHubPostalMateHudClass");
        let title = to_wide_null("QR Hub PostalMate HUD");

        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(hud_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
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
                768,
                86,
                None,
                None,
                hinst,
                None,
            )
            .ok()?;

            let font_title = create_ui_font(-12, FW_BOLD.0 as i32);
            let font_key = create_ui_font(-10, FW_NORMAL.0 as i32);
            let font_compact = create_ui_font(-11, FW_SEMIBOLD.0 as i32);
            let font_status = create_ui_font(-11, FW_NORMAL.0 as i32);

            let mut rt = HudRuntime {
                hwnd,
                visible: false,
                bounds: RECT {
                    left: 0,
                    top: 0,
                    right: 768,
                    bottom: 86,
                },
                state: HudState::default(),
                buttons: Vec::new(),
                hovered_idx: None,
                pressed_idx: None,
                tracking_mouse: false,
                dragging: false,
                drag_last_pt: POINT::default(),
                pending_actions: Vec::new(),
                pending_drag_delta: (0, 0),
                font_title,
                font_key,
                font_compact,
                font_status,
            };
            rebuild_buttons(&mut rt, 768, 86);

            HUD_RT.with(|cell| {
                *cell.borrow_mut() = Some(rt);
            });

            Some(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[allow(dead_code)]
    pub fn hide(&self) {
        hide_hud();
    }

    #[allow(dead_code)]
    pub fn update(&self, x: i32, y: i32, w: i32, h: i32, new_state: HudState) {
        update_hud(x, y, w, h, new_state);
    }

    pub fn take_events(&self) -> (Vec<HudAction>, (i32, i32)) {
        HUD_RT.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return (Vec::new(), (0, 0));
            };
            let Some(rt) = borrow.as_mut() else {
                return (Vec::new(), (0, 0));
            };
            let actions = std::mem::take(&mut rt.pending_actions);
            let delta = rt.pending_drag_delta;
            rt.pending_drag_delta = (0, 0);
            (actions, delta)
        })
    }
}

impl Drop for HudWindow {
    fn drop(&mut self) {
        let taken = HUD_RT.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
        if let Some(rt) = taken {
            unsafe {
                let _ = DestroyWindow(rt.hwnd);
                let _ = DeleteObject(rt.font_title);
                let _ = DeleteObject(rt.font_key);
                let _ = DeleteObject(rt.font_compact);
                let _ = DeleteObject(rt.font_status);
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

fn rebuild_buttons(rt: &mut HudRuntime, w: i32, h: i32) {
    rt.buttons.clear();
    let left_pad = 14;
    let right_pad = 8;
    let gap = 5;
    let avail_w = (w - left_pad - right_pad).max(460);

    // Row 1 (5 buttons)
    let r1_y = 6;
    let r1_h = 40;
    let w_rec = (avail_w * 23) / 100;
    let w_email = (avail_w * 21) / 100;
    let w_qrhub = (avail_w * 17) / 100;
    let w_pmqr = (avail_w * 16) / 100;
    let w_rcpt = avail_w - w_rec - w_email - w_qrhub - w_pmqr - gap * 4;

    let mut x = left_pad;
    rt.buttons.push(ButtonRect {
        action: HudAction::RecordPrint,
        rect: RECT {
            left: x,
            top: r1_y,
            right: x + w_rec,
            bottom: r1_y + r1_h,
        },
        title: "Record & Print".to_string(),
        shortcut: "Ctrl+Enter".to_string(),
        normal_bg: rgb(16, 148, 96),
        hover_bg: rgb(20, 175, 114),
        enabled: rt.state.record_enabled,
        compact: false,
    });
    x += w_rec + gap;

    rt.buttons.push(ButtonRect {
        action: HudAction::RecordEmail,
        rect: RECT {
            left: x,
            top: r1_y,
            right: x + w_email,
            bottom: r1_y + r1_h,
        },
        title: "Record + Email".to_string(),
        shortcut: "Ctrl+Shift+Enter".to_string(),
        normal_bg: rgb(37, 99, 235),
        hover_bg: rgb(59, 130, 246),
        enabled: rt.state.record_enabled,
        compact: false,
    });
    x += w_email + gap;

    rt.buttons.push(ButtonRect {
        action: HudAction::SummonQrHub,
        rect: RECT {
            left: x,
            top: r1_y,
            right: x + w_qrhub,
            bottom: r1_y + r1_h,
        },
        title: "QR Hub".to_string(),
        shortcut: "F3".to_string(),
        normal_bg: rgb(0, 62, 138),
        hover_bg: rgb(0, 82, 180),
        enabled: true,
        compact: false,
    });
    x += w_qrhub + gap;

    rt.buttons.push(ButtonRect {
        action: HudAction::PmQr,
        rect: RECT {
            left: x,
            top: r1_y,
            right: x + w_pmqr,
            bottom: r1_y + r1_h,
        },
        title: "PM QR".to_string(),
        shortcut: "Ctrl+Q".to_string(),
        normal_bg: rgb(109, 40, 217),
        hover_bg: rgb(124, 58, 237),
        enabled: true,
        compact: false,
    });
    x += w_pmqr + gap;

    let (rcpt_title, rcpt_bg, rcpt_hover) = if rt.state.no_receipts {
        ("NO RECEIPT", rgb(180, 83, 9), rgb(217, 119, 6))
    } else {
        ("Receipt: PRINT", rgb(22, 101, 52), rgb(21, 128, 61))
    };
    rt.buttons.push(ButtonRect {
        action: HudAction::ToggleReceipt,
        rect: RECT {
            left: x,
            top: r1_y,
            right: x + w_rcpt,
            bottom: r1_y + r1_h,
        },
        title: rcpt_title.to_string(),
        shortcut: "Ctrl+R".to_string(),
        normal_bg: rcpt_bg,
        hover_bg: rcpt_hover,
        enabled: true,
        compact: false,
    });

    // Row 2 (5 utility buttons + status area)
    let r2_y = r1_y + r1_h + 5;
    let r2_h = (h - r2_y - 5).max(26);
    x = left_pad;

    let row2_specs: [(HudAction, String, u32, u32, bool, i32); 5] = [
        (
            HudAction::Delete,
            "Delete [Ctrl+D]".to_string(),
            rgb(127, 29, 29),
            rgb(153, 27, 27),
            rt.state.delete_enabled,
            96,
        ),
        (
            HudAction::FocusScan,
            "Scan Box [F2]".to_string(),
            rgb(42, 51, 68),
            rgb(56, 68, 90),
            true,
            88,
        ),
        (
            HudAction::CarrierMenu,
            "Carrier \u{25BE} [F4]".to_string(),
            rgb(42, 51, 68),
            rgb(56, 68, 90),
            true,
            96,
        ),
        (
            HudAction::ToggleSkipEmail,
            if rt.state.skip_email {
                "No-Email: ON".to_string()
            } else {
                "No-Email: OFF".to_string()
            },
            if rt.state.skip_email {
                rgb(15, 118, 110)
            } else {
                rgb(71, 85, 105)
            },
            if rt.state.skip_email {
                rgb(20, 140, 130)
            } else {
                rgb(100, 116, 139)
            },
            true,
            94,
        ),
        (
            HudAction::ToggleDropdownFix,
            if rt.state.dropdown_fix {
                "1-Click: ON".to_string()
            } else {
                "1-Click: OFF".to_string()
            },
            if rt.state.dropdown_fix {
                rgb(15, 118, 110)
            } else {
                rgb(71, 85, 105)
            },
            if rt.state.dropdown_fix {
                rgb(20, 140, 130)
            } else {
                rgb(100, 116, 139)
            },
            true,
            84,
        ),
    ];

    for (action, title, bg, hover, enabled, bw) in row2_specs {
        rt.buttons.push(ButtonRect {
            action,
            rect: RECT {
                left: x,
                top: r2_y,
                right: x + bw,
                bottom: r2_y + r2_h,
            },
            title,
            shortcut: String::new(),
            normal_bg: bg,
            hover_bg: hover,
            enabled,
            compact: true,
        });
        x += bw + gap;
    }
}

fn hit_test_button(rt: &HudRuntime, x: i32, y: i32) -> Option<usize> {
    rt.buttons
        .iter()
        .position(|b| x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom)
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let cursor_id = HUD_RT.with(|cell| {
                let Ok(borrow) = cell.try_borrow() else {
                    return IDC_ARROW;
                };
                let Some(rt) = borrow.as_ref() else {
                    return IDC_ARROW;
                };
                let lx = pt.x - rt.bounds.left;
                let ly = pt.y - rt.bounds.top;
                if lx <= 12 {
                    IDC_SIZEALL
                } else if hit_test_button(rt, lx, ly).is_some() {
                    IDC_HAND
                } else {
                    IDC_ARROW
                }
            });
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as i32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut move_pos: Option<(i32, i32, i32, i32)> = None;
            let mut need_invalidate = false;
            HUD_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(rt) = borrow.as_mut() else {
                    return;
                };
                if rt.dragging {
                    let mut cur = POINT::default();
                    if GetCursorPos(&mut cur).is_ok() {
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
                            move_pos = Some((
                                rt.bounds.left,
                                rt.bounds.top,
                                rt.bounds.right - rt.bounds.left,
                                rt.bounds.bottom - rt.bounds.top,
                            ));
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
                let hit = hit_test_button(rt, lx, ly);
                if hit != rt.hovered_idx {
                    rt.hovered_idx = hit;
                    need_invalidate = true;
                }
            });
            if let Some((bx, by, bw, bh)) = move_pos {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, bx, by, bw, bh, SWP_NOACTIVATE);
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = HUD_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(rt) = borrow.as_mut() {
                    rt.tracking_mouse = false;
                    rt.hovered_idx = None;
                    rt.pressed_idx = None;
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
            let lx = (lparam.0 & 0xFFFF) as i16 as i32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut start_capture = false;
            let mut need_invalidate = false;
            HUD_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(rt) = borrow.as_mut() else {
                    return;
                };
                if let Some(idx) = hit_test_button(rt, lx, ly) {
                    rt.pressed_idx = Some(idx);
                    need_invalidate = true;
                } else {
                    rt.dragging = true;
                    let _ = GetCursorPos(&mut rt.drag_last_pt);
                    start_capture = true;
                }
            });
            if start_capture {
                SetCapture(hwnd);
            }
            if need_invalidate {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as i32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut release_cap = false;
            let mut need_invalidate = false;
            HUD_RT.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(rt) = borrow.as_mut() else {
                    return;
                };
                if rt.dragging {
                    rt.dragging = false;
                    release_cap = true;
                    return;
                }
                let pressed = rt.pressed_idx.take();
                let hit = hit_test_button(rt, lx, ly);
                if let (Some(p), Some(h)) = (pressed, hit) {
                    if p == h {
                        let action = rt.buttons[h].action;
                        rt.pending_actions.push(action);
                    }
                }
                need_invalidate = true;
            });
            if release_cap {
                let _ = ReleaseCapture();
            }
            if need_invalidate {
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

                HUD_RT.with(|cell| {
                    if let Ok(borrow) = cell.try_borrow() {
                        if let Some(rt) = borrow.as_ref() {
                            paint_hud(mem_dc, rt, w, h);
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

unsafe fn paint_hud(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rt: &HudRuntime,
    w: i32,
    h: i32,
) {
    // Background
    let bg_brush = CreateSolidBrush(COLORREF(rgb(20, 24, 33)));
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    FillRect(dc, &full, bg_brush);
    let _ = DeleteObject(bg_brush);

    // Outer border (PostalAnnex navy tint)
    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(56, 76, 112)));
    let null_brush = CreateSolidBrush(COLORREF(rgb(20, 24, 33)));
    let old_pen = SelectObject(dc, border_pen);
    let old_brush = SelectObject(dc, null_brush);
    let _ = RoundRect(dc, 0, 0, w, h, 8, 8);
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    let _ = DeleteObject(border_pen);
    let _ = DeleteObject(null_brush);

    // Left drag-grip dots
    let dot_brush = CreateSolidBrush(COLORREF(rgb(96, 114, 145)));
    let dot_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(96, 114, 145)));
    let op = SelectObject(dc, dot_pen);
    let ob = SelectObject(dc, dot_brush);
    for row in 0..5 {
        let y = 18 + row * 12;
        let _ = Ellipse(dc, 4, y, 8, y + 4);
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    let _ = DeleteObject(dot_brush);
    let _ = DeleteObject(dot_pen);

    SetBkMode(dc, TRANSPARENT);

    let btn_border_pen = CreatePen(PS_SOLID, 1, COLORREF(rgb(88, 102, 128)));
    let disabled_bg = rgb(35, 41, 54);
    let text_light = COLORREF(rgb(241, 245, 249));
    let text_sub = COLORREF(rgb(212, 228, 248));
    let text_disabled = COLORREF(rgb(100, 116, 139));

    for (idx, btn) in rt.buttons.iter().enumerate() {
        let hovered = rt.hovered_idx == Some(idx);
        let pressed = rt.pressed_idx == Some(idx);
        let fill_col = if !btn.enabled {
            disabled_bg
        } else if pressed {
            darken_rgb(btn.normal_bg)
        } else if hovered {
            btn.hover_bg
        } else {
            btn.normal_bg
        };

        let fill_brush = CreateSolidBrush(COLORREF(fill_col));
        let p0 = SelectObject(dc, btn_border_pen);
        let b0 = SelectObject(dc, fill_brush);
        let _ = RoundRect(
            dc,
            btn.rect.left,
            btn.rect.top,
            btn.rect.right,
            btn.rect.bottom,
            8,
            8,
        );
        SelectObject(dc, p0);
        SelectObject(dc, b0);
        let _ = DeleteObject(fill_brush);

        if btn.compact {
            let f0 = SelectObject(dc, rt.font_compact);
            SetTextColor(dc, if btn.enabled { text_light } else { text_disabled });
            let mut r = btn.rect;
            let mut wide = to_wide_null(&btn.title);
            let n = wide.len().saturating_sub(1);
            let _ = DrawTextW(
                dc,
                &mut wide[..n],
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            SelectObject(dc, f0);
        } else {
            let mid_y = btn.rect.top + ((btn.rect.bottom - btn.rect.top) * 56) / 100;
            let mut top_r = RECT {
                left: btn.rect.left + 2,
                top: btn.rect.top + 2,
                right: btn.rect.right - 2,
                bottom: mid_y,
            };
            let f0 = SelectObject(dc, rt.font_title);
            SetTextColor(dc, if btn.enabled { text_light } else { text_disabled });
            let mut title_w = to_wide_null(&btn.title);
            let title_n = title_w.len().saturating_sub(1);
            let _ = DrawTextW(
                dc,
                &mut title_w[..title_n],
                &mut top_r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            if !btn.shortcut.is_empty() {
                let mut bot_r = RECT {
                    left: btn.rect.left + 2,
                    top: mid_y - 2,
                    right: btn.rect.right - 2,
                    bottom: btn.rect.bottom - 2,
                };
                SelectObject(dc, rt.font_key);
                SetTextColor(dc, if btn.enabled { text_sub } else { text_disabled });
                let mut key_w = to_wide_null(&btn.shortcut);
                let key_n = key_w.len().saturating_sub(1);
                let _ = DrawTextW(
                    dc,
                    &mut key_w[..key_n],
                    &mut bot_r,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            SelectObject(dc, f0);
        }
    }

    let _ = DeleteObject(btn_border_pen);

    // Status text to the right of Row 2 buttons
    if let Some(last_btn) = rt.buttons.last() {
        let status_left = last_btn.rect.right + 8;
        if w - 8 - status_left > 50 {
            let mut sr = RECT {
                left: status_left,
                top: last_btn.rect.top,
                right: w - 8,
                bottom: last_btn.rect.bottom,
            };
            let f0 = SelectObject(dc, rt.font_status);
            SetTextColor(
                dc,
                if rt.state.status_highlight {
                    COLORREF(rgb(125, 211, 252))
                } else {
                    COLORREF(rgb(148, 163, 184))
                },
            );
            let mut st_w = to_wide_null(&rt.state.status_text);
            let st_n = st_w.len().saturating_sub(1);
            let _ = DrawTextW(
                dc,
                &mut st_w[..st_n],
                &mut sr,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            SelectObject(dc, f0);
        }
    }
}

fn darken_rgb(c: u32) -> u32 {
    let r = ((c & 0xFF) * 85) / 100;
    let g = (((c >> 8) & 0xFF) * 85) / 100;
    let b = (((c >> 16) & 0xFF) * 85) / 100;
    r | (g << 8) | (b << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_show_paint_and_hide_does_not_reentrantly_panic() {
        let hud = HudWindow::create().expect("HudWindow::create should succeed");
        update_hud(-2000, -2000, 760, 86, HudState::default());
        update_hud(
            -2000,
            -2000,
            760,
            86,
            HudState {
                record_enabled: true,
                no_receipts: true,
                status_text: "Test paint".to_string(),
                status_highlight: true,
                ..Default::default()
            },
        );
        hide_hud();
        drop(hud);
    }
}
