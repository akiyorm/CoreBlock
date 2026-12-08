//! Direct2D + DirectWrite rendering for the custom CoreBlock chrome.
//!
//! Layout coordinates are device independent pixels (DIPs): the render target
//! carries the monitor DPI, so the same logical numbers are crisp on every
//! scale. Text is drawn with grayscale antialiasing, per-primitive geometry
//! antialiasing, Inter with optical a family switch and OpenType alternates
//! loaded from memory, so no font has to be installed.

use std::collections::HashMap;

use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteInMemoryFontFileLoader, IDWriteInlineObject, IDWriteTextFormat,
    IDWriteTextLayout, IDWriteTextLayout1, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

pub const FONT_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
pub const FONT_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/Inter-Medium.ttf");
pub const FONT_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");
pub const FONT_DISPLAY_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/InterDisplay-Medium.ttf");
pub const FONT_DISPLAY_SEMIBOLD: &[u8] =
    include_bytes!("../../assets/fonts/InterDisplay-SemiBold.ttf");

const FONT_FILES: [&[u8]; 5] = [
    FONT_REGULAR,
    FONT_MEDIUM,
    FONT_SEMIBOLD,
    FONT_DISPLAY_MEDIUM,
    FONT_DISPLAY_SEMIBOLD,
];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w - dx * 2.0, self.h - dy * 2.0)
    }

    pub fn to_d2d(self) -> windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
        windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TextKey {
    size: u32,
    weight: u16,
    align: u8,
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    // Kept alive for the lifetime of the process: the loader owns the memory
    // font file references used by the custom collection.
    _loader: Option<IDWriteInMemoryFontFileLoader>,
    _collection1: Option<IDWriteFontCollection1>,
    collection: Option<IDWriteFontCollection>,
    rt: Option<ID2D1HwndRenderTarget>,
    target: Option<ID2D1RenderTarget>,
    brushes: HashMap<u32, ID2D1SolidColorBrush>,
    formats: HashMap<TextKey, IDWriteTextFormat>,
    ellipsis: HashMap<TextKey, IDWriteInlineObject>,
    typographies: HashMap<u32, IDWriteTypography>,
    dpi: f32,
    pixel: (u32, u32),
}

impl Renderer {
    pub fn new(dpi: f32) -> Option<Self> {
        // The Direct2D factory is apartment agnostic and does not require a COM
        // initialisation call.
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
        let dwrite: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
        let (loader, collection1, collection) = Self::load_fonts(&dwrite);
        Some(Self {
            d2d,
            dwrite,
            _loader: loader,
            _collection1: collection1,
            collection,
            rt: None,
            target: None,
            brushes: HashMap::new(),
            formats: HashMap::new(),
            ellipsis: HashMap::new(),
            typographies: HashMap::new(),
            dpi: dpi.max(1.0),
            pixel: (0, 0),
        })
    }

    /// Builds a private font collection from the five embedded Inter files and
    /// returns the base collection used by every text format.
    fn load_fonts(
        dwrite: &IDWriteFactory,
    ) -> (
        Option<IDWriteInMemoryFontFileLoader>,
        Option<IDWriteFontCollection1>,
        Option<IDWriteFontCollection>,
    ) {
        unsafe {
            let Ok(factory5) = dwrite.cast::<IDWriteFactory5>() else {
                return (None, None, None);
            };
            let Ok(loader) = factory5.CreateInMemoryFontFileLoader() else {
                return (None, None, None);
            };
            let Ok(loader_base) = loader.cast::<windows::Win32::Graphics::DirectWrite::IDWriteFontFileLoader>() else {
                return (None, None, None);
            };
            if dwrite.RegisterFontFileLoader(&loader_base).is_err() {
                return (None, None, None);
            }
            let Ok(builder) = factory5.CreateFontSetBuilder() else {
                return (None, None, None);
            };
            for bytes in FONT_FILES {
                let file = loader.CreateInMemoryFontFileReference(
                    dwrite,
                    bytes.as_ptr().cast(),
                    bytes.len() as u32,
                    None::<&windows::core::IUnknown>,
                );
                let Ok(file) = file else {
                    return (None, None, None);
                };
                if builder.AddFontFile(&file).is_err() {
                    return (None, None, None);
                }
            }
            let Ok(set) = builder.CreateFontSet() else {
                return (None, None, None);
            };
            let Ok(collection) = factory5.CreateFontCollectionFromFontSet(&set) else {
                return (None, None, None);
            };
            let base: IDWriteFontCollection = match collection.cast() {
                Ok(base) => base,
                Err(_) => return (None, None, None),
            };
            (Some(loader), Some(collection), Some(base))
        }
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        let dpi = dpi.max(1.0);
        self.dpi = dpi;
        if let Some(target) = self.target.as_ref() {
            unsafe {
                target.SetDpi(dpi, dpi);
            }
        }
    }

    /// Targets the given HWND client area in physical pixels.
    /// True when the embedded Inter files produced a private collection. Used
    /// by the font test; the renderer falls back to Segoe UI otherwise.
    #[cfg(test)]
    pub fn has_embedded_fonts(&self) -> bool {
        self.collection.is_some()
    }

    pub fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        if let Some(rt) = self.rt.as_ref() {
            if self.pixel != (width, height) {
                let size = D2D_SIZE_U {
                    width,
                    height,
                };
                unsafe {
                    if rt.Resize(&size).is_ok() {
                        self.pixel = (width, height);
                        self.brushes.clear();
                    } else {
                        self.rt = None;
                        self.target = None;
                    }
                }
            }
            if self.rt.is_some() {
                return true;
            }
        }
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: self.dpi,
            dpiY: self.dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let target = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width,
                height,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { self.d2d.CreateHwndRenderTarget(&properties, &target) };
        let Ok(rt) = rt else {
            return false;
        };
        let Ok(target) = rt.cast::<ID2D1RenderTarget>() else {
            return false;
        };
        unsafe {
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        self.rt = Some(rt);
        self.target = Some(target);
        self.pixel = (width, height);
        self.brushes.clear();
        true
    }

    pub fn begin(&mut self) -> bool {
        let Some(target) = self.target.as_ref() else {
            return false;
        };
        unsafe { target.BeginDraw() };
        true
    }

    pub fn end(&mut self) {
        let Some(target) = self.target.as_ref() else {
            return;
        };
        unsafe {
            if target.EndDraw(None, None).is_err() {
                self.rt = None;
                self.target = None;
                self.brushes.clear();
            }
        }
    }

    pub fn clear(&mut self, color: u32) {
        let Some(rt) = self.target.as_ref() else {
            return;
        };
        let color = rgba(color);
        unsafe {
            rt.Clear(Some(&color));
        }
    }

    fn brush(&mut self, color: u32) -> Option<ID2D1SolidColorBrush> {
        if let Some(brush) = self.brushes.get(&color) {
            return Some(brush.clone());
        }
        let rt = self.target.as_ref()?;
        let color = rgba(color);
        let brush: ID2D1SolidColorBrush =
            unsafe { rt.CreateSolidColorBrush(&color, None) }.ok()?;
        self.brushes.insert(color_key(color), brush.clone());
        Some(brush)
    }

    pub fn fill(&mut self, rect: Rect, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.FillRectangle(&rect.to_d2d(), &brush);
            }
        }
    }

    pub fn fill_round(&mut self, rect: Rect, radius: f32, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.FillRoundedRectangle(&rr, &brush);
            }
        }
    }

    pub fn stroke_round(&mut self, rect: Rect, radius: f32, width: f32, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: inset_half(rect, width * 0.5).to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.DrawRoundedRectangle(&rr, &brush, width, None);
            }
        }
    }

    pub fn hline(&mut self, x: f32, y: f32, width: f32, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F { x, y: y + 0.5 },
                    D2D_POINT_2F {
                        x: x + width,
                        y: y + 0.5,
                    },
                    &brush,
                    1.0,
                    None,
                );
            }
        }
    }

    pub fn vline(&mut self, x: f32, y: f32, height: f32, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F { x: x + 0.5, y },
                    D2D_POINT_2F {
                        x: x + 0.5,
                        y: y + height,
                    },
                    &brush,
                    1.0,
                    None,
                );
            }
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F { x: x1, y: y1 },
                    D2D_POINT_2F { x: x2, y: y2 },
                    &brush,
                    width,
                    None,
                );
            }
        }
    }

    pub fn push_clip(&mut self, rect: Rect) {
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.PushAxisAlignedClip(&rect.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            }
        }
    }

    pub fn pop_clip(&mut self) {
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }
    }

    pub fn text(
        &mut self,
        rect: Rect,
        text: &str,
        size: f32,
        weight: u16,
        color: u32,
        align: Align,
    ) {
        if text.is_empty() || rect.w <= 0.0 {
            return;
        }
        let Some(layout) = self.layout(text, size, weight, align, rect.w, rect.h) else {
            return;
        };
        let Some(brush) = self.brush(color) else {
            return;
        };
        if let Some(rt) = self.target.as_ref() {
            unsafe {
                rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: rect.x,
                        y: rect.y,
                    },
                    &layout,
                    &brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
    }

    /// Width in DIPs of a single line, used for caret placement, hit testing and
    /// centering small labels.
    pub fn measure(&mut self, text: &str, size: f32, weight: u16) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Some(layout) = self.layout(text, size, weight, Align::Left, 4096.0, size * 3.0) else {
            return 0.0;
        };
        let mut metrics = Default::default();
        unsafe {
            if layout.GetMetrics(&mut metrics).is_err() {
                return 0.0;
            }
        }
        metrics.widthIncludingTrailingWhitespace
    }

    fn format(&mut self, key: TextKey) -> Option<IDWriteTextFormat> {
        if let Some(format) = self.formats.get(&key) {
            return Some(format.clone());
        }
        let size = f32::from_bits(key.size);
        let family = if size >= 20.0 {
            "Inter Display"
        } else {
            "Inter"
        };
        let weight = DWRITE_FONT_WEIGHT(key.weight as i32);
        let mut format = None;
        if let Some(collection) = self.collection.as_ref() {
            format = unsafe {
                self.dwrite.CreateTextFormat(
                    &HSTRING::from(family),
                    Some(collection),
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::from("en-us"),
                )
            }
            .ok();
        }
        if format.is_none() {
            // The private collection is a best effort: fall back to a system
            // face so the interface never loses its text.
            format = unsafe {
                self.dwrite.CreateTextFormat(
                    &HSTRING::from("Segoe UI"),
                    None::<&IDWriteFontCollection>,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::from("en-us"),
                )
            }
            .ok();
        }
        let format = format?;
        unsafe {
            let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = format.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP);
        }
        self.formats.insert(key, format.clone());
        Some(format)
    }

    fn ellipsis(&mut self, key: TextKey) -> Option<IDWriteInlineObject> {
        if let Some(sign) = self.ellipsis.get(&key) {
            return Some(sign.clone());
        }
        let format = self.format(key)?;
        let sign = unsafe { self.dwrite.CreateEllipsisTrimmingSign(&format) }.ok()?;
        self.ellipsis.insert(key, sign.clone());
        Some(sign)
    }

    fn typography(&mut self, size: f32) -> Option<IDWriteTypography> {
        let key = size.to_bits();
        if let Some(typography) = self.typographies.get(&key) {
            return Some(typography.clone());
        }
        let typography = unsafe { self.dwrite.CreateTypography() }.ok()?;
        for tag in [u32::from_le_bytes(*b"cv05"), u32::from_le_bytes(*b"cv11")] {
            let feature = DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG(tag),
                parameter: 1,
            };
            unsafe {
                let _ = typography.AddFontFeature(feature);
            }
        }
        self.typographies.insert(key, typography.clone());
        Some(typography)
    }

    fn layout(
        &mut self,
        text: &str,
        size: f32,
        weight: u16,
        align: Align,
        max_width: f32,
        max_height: f32,
    ) -> Option<IDWriteTextLayout> {
        let align_key = match align {
            Align::Left => 0,
            Align::Center => 1,
            Align::Right => 2,
        };
        let key = TextKey {
            size: size.to_bits(),
            weight,
            align: align_key,
        };
        let format = self.format(key)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe {
            self.dwrite.CreateTextLayout(
                &wide,
                &format,
                max_width.max(1.0),
                max_height.max(1.0),
            )
        }
        .ok()?;
        let text_alignment: DWRITE_TEXT_ALIGNMENT = match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        unsafe {
            let _ = layout.SetTextAlignment(text_alignment);
        }
        let trailing = if size >= 20.0 {
            -0.40
        } else if size >= 13.0 {
            -0.06
        } else {
            0.08
        };
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: text.encode_utf16().count() as u32,
        };
        if let Ok(layout1) = layout.cast::<IDWriteTextLayout1>() {
            unsafe {
                let _ = layout1.SetCharacterSpacing(0.0, trailing, 0.0, range);
                if let Some(typography) = self.typography(size) {
                    let _ = layout1.SetTypography(&typography, range);
                }
            }
        }
        if let Some(sign) = self.ellipsis(key) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            unsafe {
                let _ = layout.SetTrimming(&trimming, &sign);
            }
        }
        Some(layout)
    }
}

fn inset_half(rect: Rect, amount: f32) -> Rect {
    Rect::new(
        rect.x + amount,
        rect.y + amount,
        rect.w - amount * 2.0,
        rect.h - amount * 2.0,
    )
}

fn rgba(color: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((color >> 16) & 0xFF) as f32 / 255.0,
        g: ((color >> 8) & 0xFF) as f32 / 255.0,
        b: (color & 0xFF) as f32 / 255.0,
        a: ((color >> 24) & 0xFF) as f32 / 255.0,
    }
}

fn color_key(color: D2D1_COLOR_F) -> u32 {
    let a = (color.a * 255.0).round() as u32;
    let r = (color.r * 255.0).round() as u32;
    let g = (color.g * 255.0).round() as u32;
    let b = (color.b * 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}
