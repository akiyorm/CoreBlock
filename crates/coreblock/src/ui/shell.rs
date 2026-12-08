//! Custom-drawn CoreBlock dashboard shell.
//!
//! The whole visual layer (header, cards, typography, animation) is painted on
//! an `ExternCanvas` with a double buffered GDI surface. Only interactive
//! widgets (text fields, list box, buttons) are native controls placed on top.

#![allow(dead_code)]

use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;

use super::paint::{
    at, blend, inflate, rect, width, Color, FontId, Painter, Surface, DT_CENTER_SINGLE,
    DT_LEFT_SINGLE, DT_RIGHT_SINGLE, DT_WRAP,
};
use super::theme::{
    poll as poll_buttons, ACCENT, ACCENT_SOFT, BG_BOTTOM, BG_TOP, BORDER, BORDER_SOFT, CARD,
    CARD_SOFT, DANGER, LIST_BG, MUTED, SUCCESS, TEXT, TEXT_DIM, WARNING,
};

const HEADER_H: i32 = 196;
const MARGIN: i32 = 24;
const GAP: i32 = 16;
const CARD_PAD: i32 = 20;

pub struct Layout {
    pub w: i32,
    pub h: i32,
    pub cards_top: i32,
    pub left: RECT,
    pub right: RECT,
    pub text_card: RECT,
    pub domain_input: RECT,
    pub add_button: RECT,
    pub domain_list: RECT,
    pub remove_button: RECT,
    pub password_input: RECT,
    pub recovery_input: RECT,
    pub cooldown_input: RECT,
    pub date_input: RECT,
    pub lock_button: RECT,
    pub unlock_button: RECT,
    pub cancel_button: RECT,
    pub path_input: RECT,
    pub browse_button: RECT,
    pub open_button: RECT,
    pub save_button: RECT,
    pub toggle: RECT,
    pub status_top: i32,
    pub footer_top: i32,
}

impl Layout {
    pub fn compute(w: i32, h: i32) -> Layout {
        let content_w = (w - MARGIN * 2).max(640);
        let right_w = if content_w > 860 {
            360
        } else {
            (content_w as f32 * 0.4) as i32
        };
        let left_w = content_w - right_w - GAP;

        let cards_top = HEADER_H + GAP;
        let text_h = 150;
        let footer_h = 62;
        let text_top = (h - footer_h - text_h).max(cards_top + 300);
        let cards_h = text_top - GAP - (cards_top);

        let left = rect(MARGIN, cards_top, MARGIN + left_w, cards_top + cards_h);
        let right = rect(MARGIN + left_w + GAP, cards_top, w - MARGIN, cards_top + cards_h);
        let text_card = rect(MARGIN, text_top, w - MARGIN, text_top + text_h);

        let inner_left = left_w - CARD_PAD * 2;
        let domain_input = at(left.left + CARD_PAD, left.top + 48, inner_left - 108, 36);
        let add_button = at(domain_input.right + 12, left.top + 48, 96, 36);
        let remove_button = at(left.left + CARD_PAD, left.top + cards_h - 48, 150, 34);
        let domain_list = at(
            left.left + CARD_PAD,
            left.top + 96,
            inner_left,
            (left.top + cards_h - 60) - (left.top + 96),
        );

        let inner_right = right_w - CARD_PAD * 2;
        let password_input = at(right.left + CARD_PAD, right.top + 62, inner_right, 34);
        let recovery_input = at(right.left + CARD_PAD, right.top + 120, inner_right, 34);
        let cooldown_input = at(right.left + CARD_PAD, right.top + 178, 84, 34);
        let date_input = at(
            right.left + CARD_PAD + 96,
            right.top + 178,
            inner_right - 96,
            34,
        );
        let lock_button = at(right.left + CARD_PAD, right.top + 222, 136, 36);
        let unlock_button = at(
            lock_button.right + 12,
            right.top + 222,
            inner_right - 148,
            36,
        );
        let cancel_button = at(right.left + CARD_PAD, right.top + 266, inner_right, 32);

        let text_inner = (width(text_card) - CARD_PAD * 2).max(400);
        let save_w = 164;
        let open_w = 76;
        let browse_w = 94;
        let path_w = text_inner - save_w - open_w - browse_w - 24;
        let path_input = at(text_card.left + CARD_PAD, text_card.top + 40, path_w, 34);
        let browse_button = at(path_input.right + 8, text_card.top + 40, browse_w, 34);
        let open_button = at(browse_button.right + 8, text_card.top + 40, open_w, 34);
        let save_button = at(
            text_card.right - CARD_PAD - save_w,
            text_card.top + 40,
            save_w,
            34,
        );
        let toggle = at(text_card.left + CARD_PAD, text_card.top + 92, 340, 24);

        Layout {
            w,
            h,
            cards_top,
            left,
            right,
            text_card,
            domain_input,
            add_button,
            domain_list,
            remove_button,
            password_input,
            recovery_input,
            cooldown_input,
            date_input,
            lock_button,
            unlock_button,
            cancel_button,
            path_input,
            browse_button,
            open_button,
            save_button,
            toggle,
            status_top: right.top + 306,
            footer_top: text_card.bottom + 16,
        }
    }

    pub fn service_chip(&self) -> RECT {
        at(self.w - MARGIN - 214, 27, 214, 30)
    }

    pub fn kpi(&self, index: i32) -> RECT {
        let total = self.w - MARGIN * 2;
        let gap = 14;
        let card_w = (total - gap * 2) / 3;
        at(MARGIN + index * (card_w + gap), 76, card_w, 88)
   }

    pub fn toast(&self) -> RECT {
        at(self.w - MARGIN - 320, 78, 320, 58)
    }
}

#[derive(Default)]
pub struct View {
    pub version: String,
    pub chip: String,
    pub chip_ok: bool,
    pub upstream: String,
    pub proxy: String,
    pub policy: String,
    pub blocked_total: u64,
    pub last_domain: String,
    pub last_time: String,
    pub domains: usize,
    pub warning: Option<String>,
    pub locked: bool,
    pub lock_state: String,
    pub pending: Option<String>,
    pub pending_progress: f32,
    pub text_state: String,
    pub open_on_block: bool,
    pub service_error: Option<String>,
}

impl View {
    pub fn boot() -> View {
        View {
            version: "v1.0.0".to_string(),
            chip: "Bağlanıyor…".to_string(),
            chip_ok: false,
            upstream: "—".to_string(),
            proxy: "—".to_string(),
            policy: "bekliyor".to_string(),
            blocked_total: 0,
            last_domain: "—".to_string(),
            last_time: "—".to_string(),
            domains: 0,
            warning: None,
            locked: false,
            lock_state: String::new(),
            pending: None,
            pending_progress: 0.0,
            text_state: "Metin seçilmedi; varsayılan engel sayfası kullanılır.".to_string(),
            open_on_block: false,
            service_error: None,
        }
    }
}

pub struct Anim {
    clock: f32,
    last_frame: Instant,
    shown_total: f64,
    target_total: f64,
    toast_at: Option<f32>,
    toast_domain: String,
    toggle: f32,
}

impl Anim {
    fn new() -> Anim {
        Anim {
            clock: 0.0,
            last_frame: Instant::now(),
            shown_total: 0.0,
            target_total: 0.0,
            toast_at: None,
            toast_domain: String::new(),
            toggle: 0.0,
        }
    }
}

pub struct Shell {
    pub view: View,
    pub layout: Layout,
    anim: Anim,
    painter: Option<Painter>,
    surface: Option<Surface>,
    fields: Vec<usize>,
    listbox: usize,
}

impl Shell {
    pub fn new(w: i32, h: i32) -> Shell {
        Shell {
            view: View::boot(),
            layout: Layout::compute(w, h),
            anim: Anim::new(),
            painter: None,
            surface: None,
            fields: Vec::new(),
            listbox: 0,
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        if self.layout.w == w && self.layout.h == h {
            return;
        }
        self.layout = Layout::compute(w, h);
        self.surface = None;
    }

    pub fn set_fields(&mut self, fields: Vec<HWND>, listbox: HWND) {
        self.fields = fields.into_iter().map(|hwnd| hwnd as usize).collect();
        self.listbox = listbox as usize;
    }

    pub fn toast(&mut self, domain: &str) {
        self.anim.toast_at = Some(self.anim.clock);
        self.anim.toast_domain = domain.to_string();
    }

    /// Current animated position of the settings switch.
    pub fn switch_position(&self) -> f32 {
        self.anim.toggle
    }

    /// Advances all animation state. Returns the switch position when the
    /// toggle is still moving so its owner-drawn button can be refreshed.
    pub fn tick(&mut self) -> Option<f32> {
        let now = Instant::now();
        let dt = (now - self.anim.last_frame).as_secs_f32().clamp(0.0, 0.1);
        self.anim.last_frame = now;
        self.anim.clock += dt;

        poll_buttons();

        let target = self.view.blocked_total as f64;
        self.anim.target_total = target;
        let k = (dt * 7.5).min(1.0) as f64;
        self.anim.shown_total += (self.anim.target_total - self.anim.shown_total) * k;

        let goal = if self.view.open_on_block { 1.0 } else { 0.0 };
        let previous = self.anim.toggle;
        self.anim.toggle += (goal - self.anim.toggle) * (dt * 16.0).min(1.0);
        if goal - self.anim.toggle < 0.001 {
            self.anim.toggle = goal;
        }

        if (self.anim.toggle - previous).abs() > 0.0015 {
            Some(self.anim.toggle)
        } else {
            None
        }
    }

    pub fn paint(&mut self, target: HDC) {
        if self.painter.is_none() {
            self.painter = Some(Painter::new(target));
        }
        if self.surface.is_none() {
            self.surface = Surface::new(target, self.layout.w, self.layout.h);
        }
        if std::env::var("COREBLOCK_UI_DEBUG").is_ok() {
            eprintln!(
                "shell paint layout={}x{} surface={}",
                self.layout.w,
                self.layout.h,
                self.surface.is_some()
            );
        }
        let Some(surface) = self.surface.take() else {
            return;
        };
        self.draw(surface.dc);
        surface.present(target);
        self.surface = Some(surface);
    }
    fn draw(&mut self, hdc: HDC) {
        let focus = unsafe { GetFocus() } as usize;
        let Shell {
            painter,
            view,
            anim,
            layout,
            fields,
            listbox,
            ..
        } = self;
        let Some(painter) = painter.as_mut() else {
            return;
        };

        draw_background(painter, hdc, layout, anim.clock);
        debug_mark("background");
        draw_header(painter, hdc, layout, view, anim);
        debug_mark("header");
        draw_domains_card(painter, hdc, layout, view, focus, fields, *listbox, anim.clock);
        debug_mark("domains");
        draw_protection_card(painter, hdc, layout, view, focus, fields);
        debug_mark("protection");
        draw_text_card(painter, hdc, layout, view, focus, fields);
        debug_mark("text");
        draw_footer(painter, hdc, layout, view);
        debug_mark("footer");
        draw_toast(painter, hdc, layout, anim);
        debug_mark("toast");
    }
}

fn debug_mark(stage: &str) {
    if std::env::var("COREBLOCK_UI_DEBUG").is_ok() {
        eprintln!("draw: {stage}");
    }
}

// ---- Primitives ----------------------------------------------------------

fn label(p: &mut Painter, hdc: HDC, r: RECT, text: &str, color: Color) {
    p.text(hdc, r, text, FontId::Label, color, DT_LEFT_SINGLE);
}

fn body(p: &mut Painter, hdc: HDC, r: RECT, text: &str, color: Color) {
    p.text(hdc, r, text, FontId::Body, color, DT_LEFT_SINGLE);
}

fn small(p: &mut Painter, hdc: HDC, r: RECT, text: &str, color: Color) {
    p.text(hdc, r, text, FontId::Small, color, DT_LEFT_SINGLE);
}

fn tiny(p: &mut Painter, hdc: HDC, r: RECT, text: &str, color: Color) {
    p.text(hdc, r, text, FontId::Tiny, color, DT_LEFT_SINGLE);
}

fn tag(p: &mut Painter, hdc: HDC, r: RECT, text: &str, color: Color) {
    p.text(hdc, r, text, FontId::SmallStrong, color, DT_RIGHT_SINGLE);
}

fn field(p: &mut Painter, hdc: HDC, r: RECT, focused: bool) {
    let border = if focused { ACCENT } else { BORDER_SOFT };
    p.round_rect(
        hdc,
        inflate(r, 2, 2),
        9,
        Some(CARD_SOFT),
        Some((border, 1)),
    );
}

fn card(p: &mut Painter, hdc: HDC, r: RECT) {
    p.round_rect(hdc, r, 14, Some(CARD), Some((BORDER, 1)));
}

// ---- Background ----------------------------------------------------------

fn draw_background(p: &mut Painter, hdc: HDC, layout: &Layout, clock: f32) {
    let full = rect(0, 0, layout.w, layout.h);
    p.v_gradient(hdc, full, BG_TOP, BG_BOTTOM);

    // Ambient drifting light behind the header.
    let drift = (clock * 0.22).sin();
    let drift2 = (clock * 0.16 + 1.7).cos();
    let alpha = 46.0 + 14.0 * (clock * 0.8).sin();
    p.glow(
        hdc,
        (layout.w as f32 * 0.18 + drift * 26.0) as i32,
        (46.0 + drift2 * 10.0) as i32,
        430,
        alpha.clamp(10.0, 120.0) as u8,
        false,
    );
    p.glow(
        hdc,
        (layout.w as f32 * 0.72 + drift2 * 34.0) as i32,
        (-30.0 + drift * 12.0) as i32,
        380,
        (alpha * 0.7).clamp(8.0, 100.0) as u8,
        true,
    );

    // Faint separator between header and content.
    p.fill(
        hdc,
        rect(MARGIN, HEADER_H, layout.w - MARGIN, HEADER_H + 1),
        [23, 31, 44],
    );
}

// ---- Header --------------------------------------------------------------

fn draw_header(p: &mut Painter, hdc: HDC, layout: &Layout, view: &View, anim: &Anim) {
    // Logo tile.
    let logo = at(MARGIN, 24, 36, 36);
    p.round_rect(hdc, logo, 10, Some(ACCENT), None);
    let shield = [
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 18,
            y: logo.top + 9,
        },
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 27,
            y: logo.top + 13,
        },
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 26,
            y: logo.top + 22,
        },
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 18,
            y: logo.top + 28,
        },
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 10,
            y: logo.top + 22,
        },
        windows_sys::Win32::Foundation::POINT {
            x: logo.left + 9,
            y: logo.top + 13,
        },
    ];
    let brush = p.brush([255, 255, 255]);
    unsafe {
        let previous = windows_sys::Win32::Graphics::Gdi::SelectObject(hdc, brush);
        windows_sys::Win32::Graphics::Gdi::SetPolyFillMode(
            hdc,
            windows_sys::Win32::Graphics::Gdi::WINDING as i32,
        );
        windows_sys::Win32::Graphics::Gdi::Polygon(hdc, shield.as_ptr(), shield.len() as i32);
        windows_sys::Win32::Graphics::Gdi::SelectObject(hdc, previous);
    }

    // Wordmark + version chip.
    p.text(
        hdc,
        at(72, 22, 240, 28),
        "CoreBlock",
        FontId::Logo,
        TEXT,
        DT_LEFT_SINGLE,
    );
    let (mark_w, _) = p.measure(hdc, "CoreBlock", FontId::Logo);
    let chip = at(72 + mark_w + 10, 30, 54, 20);
    p.round_rect(hdc, chip, 6, Some([22, 32, 49]), Some(([42, 58, 84], 1)));
    p.text(
        hdc,
        at(chip.left, chip.top, width(chip), 20),
        &view.version,
        FontId::Tiny,
        [142, 176, 240],
        DT_CENTER_SINGLE,
    );
    tiny(
        p,
        hdc,
        at(72, 52, 300, 16),
        "Odak koruması • DNS ve SNI tabanlı engelleme",
        MUTED,
    );

    // Service state chip.
    let chip_rect = layout.service_chip();
    let active = view.chip_ok && view.service_error.is_none();
    p.round_rect(hdc, chip_rect, 15, Some(CARD), Some((BORDER, 1)));
    let dot_color = if view.service_error.is_some() {
        DANGER
    } else if active {
        SUCCESS
    } else {
        WARNING
    };
    let cx = chip_rect.left + 17;
    let cy = chip_rect.top + 15;
    let phase = (anim.clock * 0.75).fract();
    p.ring(
        hdc,
        cx,
        cy,
        5 + (phase * 9.0) as i32,
        blend(dot_color, CARD, phase * 0.85),
        1,
    );
    p.dot(hdc, cx, cy, 4, dot_color);
    if let Some(error) = view.service_error.as_deref() {
        p.text(
            hdc,
            at(cx + 12, chip_rect.top, width(chip_rect) - 24, 30),
            &format!("Bağlantı yok • {}", short(error, 22)),
            FontId::SmallStrong,
            DANGER,
            DT_LEFT_SINGLE,
        );
    } else {
        p.text(
            hdc,
            at(cx + 12, chip_rect.top, width(chip_rect) - 24, 30),
            &view.chip,
            FontId::SmallStrong,
            if active { SUCCESS } else { WARNING },
            DT_LEFT_SINGLE,
        );
    }

    // KPI cards.
    draw_stat(
        p,
        hdc,
        layout.kpi(0),
        "TOPLAM ENGELLEME",
        ACCENT,
        &format_count(anim.shown_total.round() as u64),
        "Tüm zamanlar",
        FontId::Number,
    );
    draw_stat(
        p,
        hdc,
        layout.kpi(1),
        "SON ENGELLENEN",
        WARNING,
        &view.last_domain,
        &view.last_time,
        FontId::Title,
    );
    draw_stat(
        p,
        hdc,
        layout.kpi(2),
        "ÜST KAYNAK",
        SUCCESS,
        &view.upstream,
        &format!("Proxy {}", view.proxy),
        FontId::Title,
    );
}

fn draw_stat(
    p: &mut Painter,
    hdc: HDC,
    r: RECT,
    caption: &str,
    accent: Color,
    value: &str,
    sub: &str,
    font: FontId,
) {
    p.round_rect(hdc, r, 14, Some(CARD), Some((BORDER, 1)));
    p.dot(hdc, r.left + 18, r.top + 20, 3, accent);
    p.text(
        hdc,
        at(r.left + 27, r.top + 12, width(r) - 40, 16),
        caption,
        FontId::Label,
        MUTED,
        DT_LEFT_SINGLE,
    );
    p.text(
        hdc,
        at(r.left + 18, r.top + 30, width(r) - 36, 38),
        value,
        font,
        TEXT,
        DT_LEFT_SINGLE,
    );
    tiny(
        p,
        hdc,
        at(r.left + 18, r.top + 66, width(r) - 36, 16),
        sub,
        MUTED,
    );
}

// ---- Domains card --------------------------------------------------------

fn draw_domains_card(
    p: &mut Painter,
    hdc: HDC,
    layout: &Layout,
    view: &View,
    focus: usize,
    fields: &[usize],
    listbox: usize,
    clock: f32,
) {
    let card_rect = layout.left;
    card(p, hdc, card_rect);

    p.text(
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 16, 320, 22),
        "Engellenen alan adları",
        FontId::Title,
        TEXT,
        DT_LEFT_SINGLE,
    );
    tag(
        p,
        hdc,
        at(card_rect.right - CARD_PAD - 120, card_rect.top + 18, 120, 20),
        &format!("{} site", view.domains),
        MUTED,
    );

    let input_focus = focus != 0 && fields.first().copied() == Some(focus);
    field(p, hdc, layout.domain_input, input_focus);

    let list_focus = focus != 0 && listbox == focus;
    if view.domains == 0 {
        let l = layout.domain_list;
        p.round_rect(hdc, inflate(l, 2, 2), 10, Some(CARD_SOFT), Some((BORDER_SOFT, 1)));
        p.round_rect(hdc, l, 9, Some(LIST_BG), None);
        p.text(
            hdc,
            at(l.left, l.top + 62, width(l), 22),
            "Henüz alan adı eklenmedi",
            FontId::BodyStrong,
            TEXT_DIM,
            DT_CENTER_SINGLE,
        );
        p.text(
            hdc,
            at(l.left, l.top + 88, width(l), 18),
            "Yukarıdan bir alan adı ekleyerek korumayı başlat",
            FontId::Small,
            MUTED,
            DT_CENTER_SINGLE,
        );
        // Soft pulsing hint in the empty state.
        let glow_alpha = (18.0 + 10.0 * (clock * 1.4).sin()).max(6.0) as u8;
        p.glow(hdc, l.left + width(l) / 2, l.top + 70, 140, glow_alpha, false);
    } else {
        let border = if list_focus { ACCENT } else { BORDER_SOFT };
        p.round_rect(
            hdc,
            inflate(layout.domain_list, 2, 2),
            10,
            Some(CARD_SOFT),
            Some((border, 1)),
        );
    }

    small(
        p,
        hdc,
        at(
            layout.remove_button.right + 14,
            layout.remove_button.top + 2,
            card_rect.right - CARD_PAD - layout.remove_button.right - 14,
            30,
        ),
        "Kilitliyken silmek için şifre ve bekleme süresi gerekir.",
        MUTED,
    );
}

// ---- Protection card -----------------------------------------------------

fn draw_protection_card(
    p: &mut Painter,
    hdc: HDC,
    layout: &Layout,
    view: &View,
    focus: usize,
    fields: &[usize],
) {
    let card_rect = layout.right;
    card(p, hdc, card_rect);

    p.text(
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 16, 240, 22),
        "Kilit ve kaldırma",
        FontId::Title,
        TEXT,
        DT_LEFT_SINGLE,
    );
    if view.locked {
        tag(
            p,
            hdc,
            at(card_rect.right - CARD_PAD - 130, card_rect.top + 18, 130, 20),
            if view.pending.is_some() {
                "talep açık"
            } else {
                "kilitli"
            },
            if view.pending.is_some() { WARNING } else { ACCENT },
        );
    }

    label(
        p,
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 44, 300, 16),
        "ŞİFRE (EN AZ 12 KARAKTER)",
        MUTED,
    );
    label(
        p,
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 102, 300, 16),
        "KURTARMA KODU (BOŞ = OTOMATİK ÜRET)",
        MUTED,
    );
    label(
        p,
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 160, 84, 16),
        "BEKLEME (DK)",
        MUTED,
    );
    label(
        p,
        hdc,
        at(card_rect.left + CARD_PAD + 96, card_rect.top + 160, 220, 16),
        "BİTİŞ (YYYY-AA-GG)",
        MUTED,
    );

    for (area, handle) in [
        (layout.password_input, fields.get(1).copied()),
        (layout.recovery_input, fields.get(2).copied()),
        (layout.cooldown_input, fields.get(3).copied()),
        (layout.date_input, fields.get(4).copied()),
    ] {
        field(p, hdc, area, handle == Some(focus) && focus != 0);
    }

    // Lock state / pending countdown.
    let status_area = at(
        card_rect.left + CARD_PAD,
        layout.status_top,
        width(card_rect) - CARD_PAD * 2,
        card_rect.bottom - layout.status_top - 14,
    );

    if let Some(pending) = view.pending.as_deref() {
        let track = rect(
            status_area.left,
            status_area.top,
            status_area.right,
            status_area.top + 6,
        );
        p.round_rect(hdc, track, 3, Some([25, 34, 47]), None);
        let fill_w = ((width(track) as f32 * view.pending_progress.clamp(0.0, 1.0)) as i32).max(6);
        p.round_rect(
            hdc,
            rect(track.left, track.top, track.left + fill_w, track.bottom),
            3,
            Some(ACCENT),
            None,
        );
        p.text(
            hdc,
            at(status_area.left, status_area.top + 14, width(status_area), 44),
            pending,
            FontId::Small,
            TEXT_DIM,
            DT_WRAP,
        );
    } else {
        p.text(
            hdc,
            status_area,
            &view.lock_state,
            FontId::Small,
            if view.locked { WARNING } else { TEXT_DIM },
            DT_WRAP,
        );
    }
}

// ---- Text card -----------------------------------------------------------

fn draw_text_card(
    p: &mut Painter,
    hdc: HDC,
    layout: &Layout,
    view: &View,
    focus: usize,
    fields: &[usize],
) {
    let card_rect = layout.text_card;
    card(p, hdc, card_rect);

    p.text(
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 14, 200, 22),
        "Engel metni",
        FontId::Title,
        TEXT,
        DT_LEFT_SINGLE,
    );
    tiny(
        p,
        hdc,
        at(card_rect.left + 132, card_rect.top + 18, 360, 16),
        "Engellenen sayfada ve bildirimde gösterilir",
        MUTED,
    );

    let path_focus = focus != 0 && fields.get(5).copied() == Some(focus);
    field(p, hdc, layout.path_input, path_focus);

    // The switch itself is an owner-drawn native button placed over this area so
    // it can receive clicks; only the state caption is drawn on the canvas.
    small(
        p,
        hdc,
        at(
            layout.toggle.right + 14,
            layout.toggle.top,
            width(card_rect) - CARD_PAD * 2 - width(layout.toggle) - 14,
            24,
        ),
        if view.open_on_block {
            "Açık: engellenince metin Not Defteri'nde açılır"
        } else {
            "Kapalı: engellenince yalnızca bildirim gösterilir"
        },
        MUTED,
    );

    small(
        p,
        hdc,
        at(card_rect.left + CARD_PAD, card_rect.top + 120, width(card_rect) - CARD_PAD * 2, 18),
        &view.text_state,
        MUTED,
    );
}

// ---- Footer --------------------------------------------------------------

fn draw_footer(p: &mut Painter, hdc: HDC, layout: &Layout, view: &View) {
    let y = layout.footer_top;
    let line = rect(MARGIN, y, layout.w - MARGIN, y + 18);

    if let Some(error) = view.service_error.as_deref() {
        p.dot(hdc, MARGIN + 4, y + 8, 3, DANGER);
        small(p, hdc, at(MARGIN + 14, y, width(line), 18), &format!("Servis bağlantısı yok: {error}"), DANGER);
        tiny(
            p,
            hdc,
            at(MARGIN + 14, y + 18, width(line), 16),
            "Servis çalışmıyorsa engelleme devre dışıdır. Kurulumu ve servis durumunu denetle.",
            MUTED,
        );
        return;
    }

    if let Some(warning) = view.warning.as_deref() {
        p.dot(hdc, MARGIN + 4, y + 8, 3, WARNING);
        small(
            p,
            hdc,
            at(MARGIN + 14, y, width(line) - 220, 18),
            &format!("Uyarı: {warning}"),
            WARNING,
        );
    } else {
        p.dot(hdc, MARGIN + 4, y + 8, 3, SUCCESS);
        small(
            p,
            hdc,
            at(MARGIN + 14, y, width(line) - 220, 18),
            &format!(
                "Koruma etkin • {} • tarayıcı politikası {}",
                view.version, view.policy
            ),
            TEXT_DIM,
        );
        tiny(
            p,
            hdc,
            at(MARGIN + 14, y + 18, width(line) - 220, 16),
            "Kilitliyken site silme ve kilit açma için şifre ve bekleme süresi uygulanır.",
            MUTED,
        );
    }

    tag(
        p,
        hdc,
        at(layout.w - MARGIN - 360, y, 360, 18),
        "Arayüzü kapatsan da servis arka planda çalışır",
        MUTED,
    );
}

// ---- Toast ---------------------------------------------------------------

fn draw_toast(p: &mut Painter, hdc: HDC, layout: &Layout, anim: &Anim) {
    let Some(since) = anim.toast_at else {
        return;
    };
    let elapsed = anim.clock - since;
    if elapsed > 4.2 {
        return;
    }
    let enter = (elapsed / 0.22).clamp(0.0, 1.0);
    let exit = if elapsed > 3.7 {
        ((elapsed - 3.7) / 0.5).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let eased = 1.0 - (1.0 - enter).powi(3);
    let y_off = ((-18.0 * (1.0 - eased)) - (22.0 * exit)) as i32;

    let area = layout.toast();
    let area = rect(area.left, area.top + y_off, area.right, area.bottom + y_off);
    p.round_rect(hdc, area, 12, Some([21, 30, 44]), Some((ACCENT_SOFT, 1)));
    p.dot(hdc, area.left + 18, area.top + 20, 4, ACCENT);
    p.text(
        hdc,
        at(area.left + 32, area.top + 10, width(area) - 44, 20),
        &format!("{} engellendi", anim.toast_domain),
        FontId::BodyStrong,
        TEXT,
        DT_LEFT_SINGLE,
    );
    tiny(
        p,
        hdc,
        at(area.left + 32, area.top + 31, width(area) - 44, 16),
        "CoreBlock koruması devrede",
        TEXT_DIM,
    );
}

// ---- Helpers -------------------------------------------------------------

fn short(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

pub fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

impl Default for Shell {
    fn default() -> Self {
        Shell::new(944, 813)
    }
}
