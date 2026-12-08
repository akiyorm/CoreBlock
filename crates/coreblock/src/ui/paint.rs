//! Low level GDI painting helpers used by the custom CoreBlock shell.
//!
//! Everything here is a thin, cached wrapper over GDI so the animation loop can
//! render a full frame at 60 FPS without allocating brushes, pens or fonts.

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::c_void;

use windows_sys::Win32::Foundation::{COLORREF, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, FillRect,
    GetStockObject, GradientFill, RoundRect, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FF_DONTCARE, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, GRADIENT_FILL_RECT_V,
    GRADIENT_RECT, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS, PS_SOLID, RGBQUAD, SRCCOPY,
    TRANSPARENT, TRIVERTEX,
};

pub type Color = [u8; 3];

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    [r, g, b]
}

pub fn cref(color: Color) -> COLORREF {
    (color[0] as u32) | ((color[1] as u32) << 8) | ((color[2] as u32) << 16)
}

pub fn blend(from: Color, to: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * t).round() as u8 };
    [
        mix(from[0], to[0]),
        mix(from[1], to[1]),
        mix(from[2], to[2]),
    ]
}

pub fn lighten(color: Color, t: f32) -> Color {
    blend(color, [255, 255, 255], t)
}

pub fn darken(color: Color, t: f32) -> Color {
    blend(color, [0, 0, 0], t)
}

pub const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub const fn at(x: i32, y: i32, w: i32, h: i32) -> RECT {
    rect(x, y, x + w, y + h)
}

pub fn inflate(r: RECT, dx: i32, dy: i32) -> RECT {
    rect(r.left - dx, r.top - dy, r.right + dx, r.bottom + dy)
}

pub fn offset(r: RECT, dx: i32, dy: i32) -> RECT {
    rect(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy)
}

pub fn width(r: RECT) -> i32 {
    r.right - r.left
}

pub fn height(r: RECT) -> i32 {
    r.bottom - r.top
}

pub fn contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontId {
    Logo = 0,
    Title,
    Number,
    Label,
    Body,
    BodyStrong,
    Small,
    SmallStrong,
    Tiny,
    Button,
}

const FONT_COUNT: usize = 10;

/// Wide UTF-16 buffer helper (keeps the temporary alive for the GDI call).
///
/// The buffer is always NUL terminated: `DrawTextW` treats a length of `0` as
/// "scan until the terminator", which would otherwise read past the allocation
/// for empty captions.
pub fn wide(text: &str) -> Vec<u16> {
    let mut buffer: Vec<u16> = text.encode_utf16().collect();
    buffer.push(0);
    buffer
}

/// Double buffered GDI surface bound to the canvas size.
pub struct Surface {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
}

impl Surface {
    pub fn new(reference: HDC, w: i32, h: i32) -> Option<Surface> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(reference);
            if dc.is_null() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(reference, w, h);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Surface {
                dc,
                bitmap,
                old,
                w,
                h,
            })
        }
    }

    pub fn present(&self, target: HDC) {
        unsafe {
            BitBlt(target, 0, 0, self.w, self.h, self.dc, 0, 0, SRCCOPY);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Premultiplied radial glow bitmap blended with `AlphaBlend` for cheap,
/// GPU friendly ambient lighting.
pub struct Glow {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pub size: i32,
    reference: HDC,
}

impl Glow {
    pub fn new(reference: HDC, size: i32, color: Color, strength: f32) -> Option<Glow> {
        if size <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(reference);
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: (size * size * 4) as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            info.bmiColors = [RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }];
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);

            let pixels = bits as *mut u8;
            let half = size as f32 / 2.0;
            for y in 0..size {
                for x in 0..size {
                    let dx = (x as f32 + 0.5 - half) / half;
                    let dy = (y as f32 + 0.5 - half) / half;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let falloff = (1.0 - dist).clamp(0.0, 1.0);
                    let alpha = (falloff * falloff * strength * 255.0).clamp(0.0, 255.0) as u8;
                    let index = ((y * size + x) * 4) as isize;
                    // Premultiplied BGRA for AC_SRC_ALPHA.
                    let scale = alpha as f32 / 255.0;
                    *pixels.offset(index) = (color[2] as f32 * scale) as u8;
                    *pixels.offset(index + 1) = (color[1] as f32 * scale) as u8;
                    *pixels.offset(index + 2) = (color[0] as f32 * scale) as u8;
                    *pixels.offset(index + 3) = alpha;
                }
            }

            Some(Glow {
                dc,
                bitmap,
                old,
                size,
                reference,
            })
        }
    }

    pub fn reference(&self) -> HDC {
        self.reference
    }
}

impl Drop for Glow {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Cached GDI resources plus high level drawing primitives.
pub struct Painter {
    brushes: HashMap<u32, HBRUSH>,
    pens: HashMap<(u32, i32), HPEN>,
    fonts: [HFONT; FONT_COUNT],
    glow_blue: Option<Glow>,
    glow_violet: Option<Glow>,
}

type HBRUSH = *mut c_void;
type HPEN = *mut c_void;
type HFONT = *mut c_void;
pub type HDC = *mut c_void;
type HBITMAP = *mut c_void;
type HGDIOBJ = *mut c_void;

fn create_font(size: i32, weight: i32) -> HFONT {
    let face = wide("Segoe UI\0");
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight,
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
    }
}

impl Painter {
    pub fn new(reference: HDC) -> Painter {
        let fonts = [
            create_font(24, FW_BOLD as i32),
            create_font(15, FW_SEMIBOLD as i32),
            create_font(30, FW_BOLD as i32),
            create_font(9, FW_SEMIBOLD as i32),
            create_font(13, FW_NORMAL as i32),
            create_font(13, FW_SEMIBOLD as i32),
            create_font(11, FW_NORMAL as i32),
            create_font(11, FW_SEMIBOLD as i32),
            create_font(10, FW_NORMAL as i32),
            create_font(13, FW_SEMIBOLD as i32),
        ];
        let glow_blue = Glow::new(reference, 320, [58, 120, 255], 0.55);
        let glow_violet = Glow::new(reference, 260, [128, 90, 255], 0.35);
        Painter {
            brushes: HashMap::new(),
            pens: HashMap::new(),
            fonts,
            glow_blue,
            glow_violet,
        }
    }

    pub fn brush(&mut self, color: Color) -> HBRUSH {
        let key = cref(color);
        if let Some(brush) = self.brushes.get(&key) {
            return *brush;
        }
        let brush = unsafe { CreateSolidBrush(key) };
        self.brushes.insert(key, brush);
        brush
    }

    pub fn pen(&mut self, color: Color, width: i32) -> HPEN {
        let key = (cref(color), width.max(1));
        if let Some(pen) = self.pens.get(&key) {
            return *pen;
        }
        let pen = unsafe { CreatePen(PS_SOLID as i32, key.1, key.0) };
        self.pens.insert(key, pen);
        pen
    }

    pub fn fill(&mut self, hdc: HDC, r: RECT, color: Color) {
        let brush = self.brush(color);
        unsafe {
            FillRect(hdc, &r, brush);
        }
    }

    pub fn v_gradient(&mut self, hdc: HDC, r: RECT, top: Color, bottom: Color) {
        let mut vertices = [
            TRIVERTEX {
                x: r.left,
                y: r.top,
                Red: (top[0] as u16) << 8,
                Green: (top[1] as u16) << 8,
                Blue: (top[2] as u16) << 8,
                Alpha: 0,
            },
            TRIVERTEX {
                x: r.right,
                y: r.bottom,
                Red: (bottom[0] as u16) << 8,
                Green: (bottom[1] as u16) << 8,
                Blue: (bottom[2] as u16) << 8,
                Alpha: 0,
            },
        ];
        let mesh = [GRADIENT_RECT {
            UpperLeft: 0,
            LowerRight: 1,
        }];
        unsafe {
            GradientFill(
                hdc,
                vertices.as_mut_ptr(),
                2,
                mesh.as_ptr() as *const c_void,
                1,
                GRADIENT_FILL_RECT_V,
            );
        }
    }

    pub fn round_rect(
        &mut self,
        hdc: HDC,
        r: RECT,
        radius: i32,
        fill: Option<Color>,
        border: Option<(Color, i32)>,
    ) {
        unsafe {
            let brush = match fill {
                Some(color) => self.brush(color),
                None => GetStockObject(NULL_BRUSH as i32) as HBRUSH,
            };
            let pen = match border {
                Some((color, width)) => self.pen(color, width),
                None => GetStockObject(NULL_PEN as i32) as HPEN,
            };
            let previous_brush = SelectObject(hdc, brush);
            let previous_pen = SelectObject(hdc, pen);
            RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
            SelectObject(hdc, previous_brush);
            SelectObject(hdc, previous_pen);
        }
    }

    pub fn dot(&mut self, hdc: HDC, cx: i32, cy: i32, radius: i32, color: Color) {
        let brush = self.brush(color);
        unsafe {
            let previous_brush = SelectObject(hdc, brush);
            let previous_pen = SelectObject(hdc, GetStockObject(NULL_PEN as i32) as HPEN);
            Ellipse(hdc, cx - radius, cy - radius, cx + radius + 1, cy + radius + 1);
            SelectObject(hdc, previous_brush);
            SelectObject(hdc, previous_pen);
        }
    }

    pub fn ring(&mut self, hdc: HDC, cx: i32, cy: i32, radius: i32, color: Color, width: i32) {
        let pen = self.pen(color, width);
        unsafe {
            let previous_pen = SelectObject(hdc, pen);
            let previous_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH as i32) as HBRUSH);
            Ellipse(hdc, cx - radius, cy - radius, cx + radius + 1, cy + radius + 1);
            SelectObject(hdc, previous_brush);
            SelectObject(hdc, previous_pen);
        }
    }

    pub fn text(
        &mut self,
        hdc: HDC,
        r: RECT,
        value: &str,
        font: FontId,
        color: Color,
        format: u32,
    ) -> i32 {
        let font_handle = self.fonts[font as usize];
        let mut buffer = wide(value);
        let length = buffer.len().saturating_sub(1) as i32;
        let mut area = r;
        unsafe {
            SelectObject(hdc, font_handle);
            SetTextColor(hdc, cref(color));
            SetBkMode(hdc, TRANSPARENT as i32);
            DrawTextW(
                hdc,
                buffer.as_mut_ptr(),
                length,
                &mut area,
                format,
            )
        }
    }

    pub fn measure(&mut self, hdc: HDC, value: &str, font: FontId) -> (i32, i32) {
        let font_handle = self.fonts[font as usize];
        let mut buffer = wide(value);
        let length = buffer.len().saturating_sub(1) as i32;
        let mut area = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            SelectObject(hdc, font_handle);
            DrawTextW(
                hdc,
                buffer.as_mut_ptr(),
                length,
                &mut area,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        (area.right - area.left, area.bottom - area.top)
    }

    pub fn glow(&mut self, hdc: HDC, center_x: i32, center_y: i32, size: i32, alpha: u8, violet: bool) {
        let glow = if violet {
            self.glow_violet.take()
        } else {
            self.glow_blue.take()
        };
        let Some(glow) = glow else {
            return;
        };
        let blend_function = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            AlphaBlend(
                hdc,
                center_x - size / 2,
                center_y - size / 2,
                size,
                size,
                glow.dc,
                0,
                0,
                glow.size,
                glow.size,
                blend_function,
            );
        }
        if violet {
            self.glow_violet = Some(glow);
        } else {
            self.glow_blue = Some(glow);
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            for brush in self.brushes.values() {
                DeleteObject(*brush);
            }
            for pen in self.pens.values() {
                DeleteObject(*pen);
            }
            for font in self.fonts.iter() {
                DeleteObject(*font);
            }
        }
    }
}

/// Draw text flags used by the shell.
pub const DT_LEFT_SINGLE: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
pub const DT_RIGHT_SINGLE: u32 = DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
pub const DT_CENTER_SINGLE: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
pub const DT_WRAP: u32 = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX;
