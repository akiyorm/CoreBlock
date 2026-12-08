//! Native control theming and owner-drawn buttons.
//!
//! `native-windows-gui` widgets follow the classic Win32 look. This module
//! subclasses the shell window so the embedded edit/listbox controls blend into
//! the dark dashboard, and paints the action buttons itself (owner draw).

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, InvalidateRect, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT,
    DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETMARGINS, ODS_DISABLED, ODS_SELECTED};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GetCursorPos, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, SendMessageW,
    SetWindowLongPtrW, SetWindowPos, BS_OWNERDRAW, EC_LEFTMARGIN, EC_RIGHTMARGIN, GWL_EXSTYLE,
    GWL_STYLE, GWLP_WNDPROC, LB_SETITEMHEIGHT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DRAWITEM,
    WM_ERASEBKGND, WM_PAINT, WS_BORDER, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
};

use super::paint::{blend, cref, Color};
use super::shell::Shell;

/// The dashboard shell that owns the canvas surface. Set once during `init`.
static PAINT_TARGET: AtomicPtr<Shell> = AtomicPtr::new(std::ptr::null_mut());

/// Registers the shell instance painted by the canvas subclass.
pub fn set_paint_target(target: *mut Shell) {
    PAINT_TARGET.store(target, Ordering::Release);
}

/// Publishes the animated switch position used by the owner-drawn toggle.
pub fn set_toggle(value: f32) {
    lock().toggle = value.clamp(0.0, 1.0);
}

// ---- Palette -------------------------------------------------------------

pub const BG_TOP: Color = [7, 10, 16];
pub const BG_BOTTOM: Color = [10, 15, 23];
pub const CARD: Color = [16, 21, 31];
pub const CARD_SOFT: Color = [20, 26, 38];
pub const LIST_BG: Color = [11, 16, 24];
pub const BORDER: Color = [33, 43, 59];
pub const BORDER_SOFT: Color = [26, 34, 47];
pub const TEXT: Color = [231, 237, 246];
pub const TEXT_DIM: Color = [168, 181, 201];
pub const MUTED: Color = [116, 130, 152];
pub const ACCENT: Color = [76, 139, 255];
pub const ACCENT_SOFT: Color = [43, 92, 189];
pub const SUCCESS: Color = [61, 220, 151];
pub const WARNING: Color = [255, 178, 64];
pub const DANGER: Color = [255, 106, 106];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnStyle {
    Primary,
    Secondary,
    Ghost,
    /// Owner-drawn switch + label pair used for boolean settings.
    Toggle,
}

struct ButtonSpec {
    hwnd: usize,
    style: BtnStyle,
    hover: bool,
}

struct ThemeState {
    original_proc: isize,
    canvas_original_proc: isize,
    buttons: Vec<ButtonSpec>,
    font: usize,
    brushes: HashMap<u32, usize>,
    last_focus: usize,
    toggle: f32,
}

fn state() -> &'static Mutex<ThemeState> {
    static STATE: OnceLock<Mutex<ThemeState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ThemeState {
            original_proc: 0,
            canvas_original_proc: 0,
            buttons: Vec::new(),
            font: 0,
            brushes: HashMap::new(),
            last_focus: 0,
            toggle: 0.0,
        })
    })
}

fn lock() -> std::sync::MutexGuard<'static, ThemeState> {
    match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn button_font() -> usize {
    let mut guard = lock();
    if guard.font == 0 {
        let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        let font = unsafe {
            CreateFontW(
                -13,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
                face.as_ptr(),
            )
        };
        guard.font = font as usize;
    }
    guard.font
}

fn cached_brush(color: Color) -> usize {
    let mut guard = lock();
    let key = cref(color);
    if let Some(handle) = guard.brushes.get(&key) {
        return *handle;
    }
    let brush = unsafe { CreateSolidBrush(key) };
    guard.brushes.insert(key, brush as usize);
    brush as usize
}

// ---- Painting helpers ----------------------------------------------------

unsafe fn fill_rect(hdc: *mut c_void, r: RECT, color: Color) {
    let brush = CreateSolidBrush(cref(color));
    FillRect(hdc, &r, brush);
    DeleteObject(brush);
}

unsafe fn round_fill(hdc: *mut c_void, r: RECT, radius: i32, color: Color, border: Option<Color>) {
    let brush = CreateSolidBrush(cref(color));
    let pen = match border {
        Some(border_color) => CreatePen(PS_SOLID as i32, 1, cref(border_color)),
        None => windows_sys::Win32::Graphics::Gdi::GetStockObject(NULL_PEN as i32) as *mut c_void,
    };
    let previous_brush = SelectObject(hdc, brush);
    let previous_pen = SelectObject(hdc, pen);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
    SelectObject(hdc, previous_brush);
    SelectObject(hdc, previous_pen);
    DeleteObject(brush);
    if border.is_some() {
        DeleteObject(pen);
    }
}

fn button_palette(style: BtnStyle) -> (Color, Color, Color, Color, Option<Color>) {
    match style {
        BtnStyle::Primary => (
            [46, 107, 255],
            [64, 122, 255],
            [32, 84, 214],
            [255, 255, 255],
            None,
        ),
        BtnStyle::Secondary => (
            [24, 33, 47],
            [32, 44, 62],
            [18, 25, 36],
            [204, 216, 235],
            Some([40, 53, 73]),
        ),
        BtnStyle::Ghost => (
            [18, 23, 32],
            [37, 24, 30],
            [48, 29, 36],
            [255, 128, 128],
            Some([62, 38, 47]),
        ),
        BtnStyle::Toggle => (CARD, CARD, CARD, TEXT_DIM, None),
    }
}

/// Paints the animated "open the block text in Notepad" switch.
unsafe fn paint_toggle(dis: &DRAWITEMSTRUCT, hover: bool, font: usize, progress: f32, label: &str) {
    let r = dis.rcItem;
    fill_rect(dis.hDC, r, CARD);

    let track_w = 42;
    let track_h = 22;
    let track = RECT {
        left: r.left,
        top: r.top + (r.bottom - r.top - track_h) / 2,
        right: r.left + track_w,
        bottom: r.top + (r.bottom - r.top - track_h) / 2 + track_h,
    };
    let progress = progress.clamp(0.0, 1.0);
    round_fill(
        dis.hDC,
        track,
        track_h / 2,
        blend([31, 41, 56], ACCENT, progress),
        Some(blend(BORDER, ACCENT, progress)),
    );

    let knob_radius = 7;
    let travel = (track_w - track_h) as f32 * progress;
    let cx = track.left + track_h / 2 + travel as i32;
    let cy = (track.top + track.bottom) / 2;
    let knob = RECT {
        left: cx - knob_radius,
        top: cy - knob_radius,
        right: cx + knob_radius,
        bottom: cy + knob_radius,
    };
    round_fill(
        dis.hDC,
        knob,
        knob_radius,
        if progress > 0.5 {
            [255, 255, 255]
        } else {
            [150, 164, 184]
        },
        None,
    );

    let mut area = RECT {
        left: track.right + 14,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    SelectObject(dis.hDC, font as *mut c_void);
    SetBkMode(dis.hDC, TRANSPARENT as i32);
    SetTextColor(dis.hDC, cref(if hover { TEXT } else { TEXT_DIM }));
    let mut wide: Vec<u16> = label.encode_utf16().collect();
    wide.push(0);
    DrawTextW(
        dis.hDC,
        wide.as_ptr(),
        (wide.len() - 1) as i32,
        &mut area,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
}

unsafe fn paint_button(dis: &DRAWITEMSTRUCT, style: BtnStyle, hover: bool, font: usize, toggle: f32) {
    let r = dis.rcItem;

    if style == BtnStyle::Toggle {
        let mut text = [0u16; 128];
        let length = GetWindowTextW(dis.hwndItem, text.as_mut_ptr(), text.len() as i32);
        let label = if length > 0 {
            String::from_utf16_lossy(&text[..length as usize])
        } else {
            String::new()
        };
        paint_toggle(dis, hover, font, toggle, &label);
        return;
    }

    let (base, hover_color, pressed, text_color, border) = button_palette(style);
    let disabled = dis.itemState & ODS_DISABLED != 0;
    let pressed_state = dis.itemState & ODS_SELECTED != 0;

    let mut fill = if pressed_state {
        pressed
    } else if hover {
        hover_color
    } else {
        base
    };
    if disabled {
        fill = blend(fill, CARD, 0.55);
    }

    // Mask the square corners of the owner-draw client area.
    fill_rect(dis.hDC, r, CARD);
    let body = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right - 1,
        bottom: r.bottom - 1,
    };
    round_fill(dis.hDC, body, 9, fill, if disabled { None } else { border });

    if pressed_state {
        let inset = RECT {
            left: body.left + 1,
            top: body.top + 1,
            right: body.right - 1,
            bottom: body.bottom - 3,
        };
        round_fill(dis.hDC, inset, 8, blend(fill, [0, 0, 0], 0.12), None);
    }

    let mut text = [0u16; 128];
    let length = GetWindowTextW(dis.hwndItem, text.as_mut_ptr(), text.len() as i32);
    if length <= 0 {
        return;
    }
    let mut area = r;
    SelectObject(dis.hDC, font as *mut c_void);
    SetBkMode(dis.hDC, TRANSPARENT as i32);
    SetTextColor(
        dis.hDC,
        cref(if disabled {
            blend(text_color, fill, 0.5)
        } else {
            text_color
        }),
    );
    DrawTextW(
        dis.hDC,
        text.as_ptr(),
        length,
        &mut area,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

// ---- Window subclass -----------------------------------------------------

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        WM_CTLCOLOREDIT => {
            if std::env::var("COREBLOCK_UI_DEBUG").is_ok() {
                eprintln!("ctlcolor edit");
            }
            let hdc = wparam as *mut c_void;
            SetTextColor(hdc, cref(TEXT));
            SetBkColor(hdc, cref(CARD));
            return cached_brush(CARD) as LRESULT;
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as *mut c_void;
            SetTextColor(hdc, cref(MUTED));
            SetBkColor(hdc, cref(CARD));
            return cached_brush(CARD) as LRESULT;
        }
        WM_CTLCOLORLISTBOX => {
            let hdc = wparam as *mut c_void;
            SetTextColor(hdc, cref(TEXT));
            SetBkColor(hdc, cref(LIST_BG));
            return cached_brush(LIST_BG) as LRESULT;
        }
        WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            let guard = lock();
            let found = guard
                .buttons
                .iter()
                .find(|button| button.hwnd == dis.hwndItem as usize)
                .map(|spec| (spec.style, spec.hover, guard.font, guard.toggle));
            drop(guard);
            if let Some((style, hover, font, toggle)) = found {
                paint_button(dis, style, hover, font, toggle);
                return 1;
            }
        }
        _ => {}
    }

    let original = lock().original_proc;
    if original != 0 {
        let proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            std::mem::transmute(original);
        return CallWindowProcW(Some(proc), hwnd, msg, wparam, lparam);
    }
    0
}

unsafe extern "system" fn canvas_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_PAINT {
        // `ExternCanvas` never dispatches paint events, so the shell frame is
        // composed here from the registered paint target.
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let target = PAINT_TARGET.load(Ordering::Acquire);
        if std::env::var("COREBLOCK_UI_DEBUG").is_ok() {
            eprintln!(
                "canvas paint hwnd={:?} hdc={:?} target={:?}",
                hwnd, hdc, target
            );
        }
        if !target.is_null() {
            (*target).paint(hdc);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    if msg == WM_ERASEBKGND {
        return 1;
    }
    let original = lock().canvas_original_proc;
    if original != 0 {
        let proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            std::mem::transmute(original);
        return CallWindowProcW(Some(proc), hwnd, msg, wparam, lparam);
    }
    0
}

fn subclass(
    hwnd: HWND,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    canvas: bool,
) {
    unsafe {
        let previous = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        {
            let mut guard = lock();
            if canvas {
                if guard.canvas_original_proc == 0 {
                    guard.canvas_original_proc = previous;
                }
            } else if guard.original_proc == 0 {
                guard.original_proc = previous;
            }
        }
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc as isize);
    }
}

// ---- Dark chrome ---------------------------------------------------------

/// Drops the visual style of a control so its background can be fully replaced
/// with the `WM_CTLCOLOR*` brush. Without this the themed `EDIT`/`LISTBOX`
/// border keeps painting a light frame around the dark client area.
unsafe fn strip_visual_style(hwnd: HWND) {
    let module = LoadLibraryA(b"uxtheme.dll\0".as_ptr());
    if module.is_null() {
        return;
    }
    let Some(address) = GetProcAddress(module, b"SetWindowTheme\0".as_ptr()) else {
        return;
    };
    let function: unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32 =
        std::mem::transmute(address);
    let empty: [u16; 1] = [0];
    function(hwnd, empty.as_ptr(), empty.as_ptr());
}

unsafe fn dwm_attribute(hwnd: HWND, attribute: u32, value: i32) {
    let module = LoadLibraryA(b"dwmapi.dll\0".as_ptr());
    if module.is_null() {
        return;
    }
    let Some(address) = GetProcAddress(module, b"DwmSetWindowAttribute\0".as_ptr()) else {
        return;
    };
    let function: unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32 =
        std::mem::transmute(address);
    function(hwnd, attribute, &value as *const i32 as *const c_void, 4);
}

fn apply_dark_chrome(hwnd: HWND) {
    unsafe {
        // Immersive dark title bar (Windows 10 20H1+).
        dwm_attribute(hwnd, 20, 1);
        // Rounded window corners (Windows 11).
        dwm_attribute(hwnd, 33, 2);
        // Seamless caption colours (Windows 11 22000+).
        dwm_attribute(
            hwnd,
            35,
            (BG_TOP[0] as i32) | ((BG_TOP[1] as i32) << 8) | ((BG_TOP[2] as i32) << 16),
        );
        dwm_attribute(
            hwnd,
            36,
            (TEXT[0] as i32) | ((TEXT[1] as i32) << 8) | ((TEXT[2] as i32) << 16),
        );
    }
}

// ---- Public API ----------------------------------------------------------

/// Installs the dark chrome, removes native borders from text controls and
/// switches the action buttons to owner draw.
pub fn install(
    window: HWND,
    canvas: HWND,
    buttons: &[(HWND, BtnStyle)],
    edits: &[HWND],
    listbox: HWND,
) {
    unsafe {
        let base = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        SetWindowLongPtrW(window, GWL_STYLE, (base | WS_CLIPCHILDREN as u32) as isize);

        subclass(window, window_proc, false);
        subclass(canvas, canvas_proc, true);
        apply_dark_chrome(window);

        let _ = button_font();

        for (hwnd, style) in buttons {
            let style_bits = GetWindowLongPtrW(*hwnd, GWL_STYLE) as u32;
            let new_style = (style_bits & !0x0000_000F) | BS_OWNERDRAW as u32;
            SetWindowLongPtrW(*hwnd, GWL_STYLE, new_style as isize);
            lock().buttons.push(ButtonSpec {
                hwnd: *hwnd as usize,
                style: *style,
                hover: false,
            });
            SetWindowPos(
                *hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        for hwnd in edits {
            strip_visual_style(*hwnd);
            let style = GetWindowLongPtrW(*hwnd, GWL_STYLE) as u32 & !(WS_BORDER as u32);
            SetWindowLongPtrW(*hwnd, GWL_STYLE, style as isize);
            let ex = GetWindowLongPtrW(*hwnd, GWL_EXSTYLE) as u32 & !(WS_EX_CLIENTEDGE as u32);
            SetWindowLongPtrW(*hwnd, GWL_EXSTYLE, ex as isize);
            SendMessageW(
                *hwnd,
                EM_SETMARGINS as u32,
                (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
                (10 | (8 << 16)) as isize,
            );
            SetWindowPos(
                *hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        let style = GetWindowLongPtrW(listbox, GWL_STYLE) as u32 & !(WS_BORDER as u32);
        strip_visual_style(listbox);
        SetWindowLongPtrW(listbox, GWL_STYLE, style as isize);
        let ex = GetWindowLongPtrW(listbox, GWL_EXSTYLE) as u32 & !(WS_EX_CLIENTEDGE as u32);
        SetWindowLongPtrW(listbox, GWL_EXSTYLE, ex as isize);
        SendMessageW(listbox, LB_SETITEMHEIGHT as u32, 0, 26);
        SetWindowPos(
            listbox,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Tracks hover state and keyboard focus for the owner-draw buttons.
pub fn poll() {
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut point) == 0 {
            return;
        }
    }

    let mut guard = lock();
    let mut repaint: Vec<HWND> = Vec::new();
    for button in guard.buttons.iter_mut() {
        let hwnd = button.hwnd as HWND;
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        let valid = unsafe { GetWindowRect(hwnd, &mut rect) } != 0;
        let hover = valid
            && point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.bottom;
        if hover != button.hover {
            button.hover = hover;
            repaint.push(hwnd);
        }
    }
    let focus = unsafe { GetFocus() } as usize;
    if focus != guard.last_focus {
        guard.last_focus = focus;
        repaint.extend(guard.buttons.iter().map(|button| button.hwnd as HWND));
    }
    drop(guard);

    for hwnd in repaint {
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}
