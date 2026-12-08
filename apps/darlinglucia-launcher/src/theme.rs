use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_BUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::gui::{OUTPUT, PLAY, wide};

pub const SIZE: (i32, i32) = (1120, 668);

const LEFT_BG: u32 = 0xFAF9F8;
const RIGHT_BG: u32 = 0xF4F2F0;
const HEADER_BG: u32 = 0x362C22;
const BAND_BG: u32 = 0xF3EFE9;
const EDGE: u32 = 0xDDD7CE;
const ACCENT: u32 = 0x704820;
const ACCENT_PRESSED: u32 = 0x543A20;
const SUBTLE: u32 = 0x6A5141;
const INK: u32 = 0x2E2317;
const CONSOLE_BG: u32 = 0x231D18;
const CONSOLE_INK: u32 = 0xF5E4CD;
const WHITE: u32 = 0xFCFAF7;

pub fn message(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    // SAFETY: paint/color/owner-draw messages provide live Win32 handles for the duration of the call.
    unsafe {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                if !dc.is_null() {
                    paint_layout(dc);
                }
                EndPaint(window, &paint);
                Some(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let dc = w as HDC;
                let child = l as HWND;
                let mut bounds = RECT::default();
                GetWindowRect(child, &mut bounds);
                MapWindowPoints(null_mut(), window, (&raw mut bounds).cast(), 2);
                let (ink, background) = if GetDlgCtrlID(child) == i32::from(OUTPUT) {
                    (CONSOLE_INK, CONSOLE_BG)
                } else if msg == WM_CTLCOLOREDIT {
                    (INK, 0xFFFFFF)
                } else if (54..88).contains(&bounds.top) {
                    (ACCENT, BAND_BG)
                } else if bounds.top >= 618 {
                    (SUBTLE, BAND_BG)
                } else if bounds.left >= 624 {
                    (INK, RIGHT_BG)
                } else {
                    (INK, LEFT_BG)
                };
                SetTextColor(dc, ink);
                SetBkColor(dc, background);
                SetDCBrushColor(dc, background);
                Some(GetStockObject(DC_BRUSH) as LRESULT)
            }
            WM_DRAWITEM if l != 0 => {
                let draw = &*(l as *const DRAWITEMSTRUCT);
                if draw.CtlType != ODT_BUTTON {
                    return None;
                }
                let disabled = draw.itemState & ODS_DISABLED != 0;
                let pressed = draw.itemState & ODS_SELECTED != 0;
                let primary = w == usize::from(PLAY) && !disabled;
                let bounds = draw.rcItem;
                let mut caption = [0u16; 128];
                let length =
                    GetWindowTextW(draw.hwndItem, caption.as_mut_ptr(), caption.len() as i32);
                let caption = String::from_utf16_lossy(&caption[..length.max(0) as usize]);
                let color = if primary {
                    if pressed { ACCENT_PRESSED } else { ACCENT }
                } else if pressed || disabled {
                    BAND_BG
                } else {
                    WHITE
                };
                fill(draw.hDC, bounds, if primary { color } else { 0xCCBDAE });
                let inner = RECT {
                    left: bounds.left + 1,
                    top: bounds.top + 1,
                    right: bounds.right - 1,
                    bottom: bounds.bottom - 1,
                };
                fill(draw.hDC, inner, color);
                text(
                    draw.hDC,
                    if w == usize::from(PLAY) { "▶  Play" } else { &caption },
                    bounds,
                    14,
                    if primary { 700 } else { 500 },
                    if primary {
                        WHITE
                    } else if disabled {
                        0x83796C
                    } else {
                        ACCENT
                    },
                    DT_CENTER,
                );
                if draw.itemState & ODS_FOCUS != 0 {
                    let frame = RECT {
                        left: bounds.left + 3,
                        top: bounds.top + 3,
                        right: bounds.right - 3,
                        bottom: bounds.bottom - 3,
                    };
                    DrawFocusRect(draw.hDC, &frame);
                }
                Some(1)
            }
            _ => None,
        }
    }
}

unsafe fn paint_layout(dc: HDC) {
    // SAFETY: caller passes a valid PAINTSTRUCT device context.
    unsafe {
        fill(dc, rect(0, 0, SIZE.0, 54), HEADER_BG);
        fill(dc, rect(0, 54, SIZE.0, 88), BAND_BG);
        fill(dc, rect(0, 88, 622, 616), LEFT_BG);
        fill(dc, rect(622, 88, SIZE.0, 616), RIGHT_BG);
        fill(dc, rect(0, 616, SIZE.0, SIZE.1), BAND_BG);
        fill(dc, rect(0, 87, SIZE.0, 88), EDGE);
        fill(dc, rect(622, 88, 623, 616), EDGE);
        fill(dc, rect(0, 615, SIZE.0, 616), EDGE);

        text(
            dc,
            "DarlingLucia v2",
            rect(24, 9, 420, 34),
            19,
            700,
            WHITE,
            DT_LEFT,
        );
        text(
            dc,
            "Windows D3D12 Compatibility Runtime Launcher (GPL-3.0-or-later)",
            rect(24, 31, 600, 49),
            12,
            400,
            0xD5C7B6,
            DT_LEFT,
        );
        text(
            dc,
            "PROFILE & PATHS",
            rect(24, 100, 320, 118),
            12,
            700,
            SUBTLE,
            DT_LEFT,
        );
        text(
            dc,
            "GRAPHICS & PERFORMANCE",
            rect(24, 272, 320, 290),
            12,
            700,
            SUBTLE,
            DT_LEFT,
        );
        text(
            dc,
            "RUNTIME CONSOLE & LOGS",
            rect(642, 100, 1080, 118),
            12,
            700,
            SUBTLE,
            DT_LEFT,
        );
    }
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

unsafe fn fill(dc: HDC, bounds: RECT, color: u32) {
    // SAFETY: valid HDC and stock DC_BRUSH handle.
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, &bounds, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}

unsafe fn text(dc: HDC, value: &str, mut bounds: RECT, height: i32, weight: i32, color: u32, align: u32) {
    // SAFETY: creates a temporary font, selects it for DrawTextW, restores previous font, and deletes it.
    unsafe {
        let face = wide("Segoe UI");
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            0,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let prev = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        let mut wide_text = wide(value);
        DrawTextW(
            dc,
            wide_text.as_mut_ptr(),
            -1,
            &raw mut bounds,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(dc, prev);
        DeleteObject(font);
    }
}
