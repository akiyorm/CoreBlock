//! Painting for the CoreBlock shell. All geometry is in DIPs and every shape
//! is drawn through Direct2D; no native child controls are involved.

use super::d2d::{Align, Rect, Renderer};
use super::*;

impl App {
    pub(super) fn paint(&mut self) {
        let layout = self.layout();
        let width = layout.width;
        let height = layout.height;
        let page = self.page;
        let view = self.view.clone();
        let hover = self.hover;
        let focused = self.focused;
        let caret_on = self.caret_on;
        let selection = self.selection;
        let scroll = self.scroll;
        let domains = self.domains.clone();
        let online = view.online;
        let pending = view.pending.clone();
        let detail = view.detail.clone();
        let chip = view.chip.clone();
        let chip_ok = view.chip_ok;
        let locked = view.locked;
        let open_on_block = view.open_on_block;
        let domain = self.domain.clone();
        let password = self.password.clone();
        let cooldown = self.cooldown.clone();
        let lock_date = self.lock_date.clone();
        let text_path = self.text_path.clone();

        if self.renderer.is_none() {
            self.renderer = Renderer::new(self.dpi);
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let pixel = self.client_px;
        if !renderer.ensure_target(
            self.hwnd,
            pixel.0.max(1) as u32,
            pixel.1.max(1) as u32,
        ) {
            return;
        }
        if !renderer.begin() {
            return;
        }
        renderer.clear(BG);

        // ---- Shell -------------------------------------------------------
        renderer.fill(Rect::new(0.0, 0.0, SIDEBAR, height), SIDEBAR_BG);
        renderer.vline(SIDEBAR, 0.0, height, BORDER);
        renderer.hline(SIDEBAR + 1.0, HEADER_DIVIDER, width - SIDEBAR, BORDER);

        renderer.fill_round(Rect::new(20.0, 9.0, 22.0, 22.0), 6.0, ACCENT);
        renderer.fill_round(Rect::new(27.0, 16.0, 8.0, 8.0), 2.0, BG);
        renderer.text(
            Rect::new(52.0, 0.0, 170.0, TITLEBAR),
            "CoreBlock",
            13.5,
            500,
            TEXT_ACTIVE,
            Align::Left,
        );
        renderer.text(
            Rect::new(24.0, 78.0, 188.0, 18.0),
            "WORKSPACE",
            12.5,
            400,
            TEXT_DIM,
            Align::Left,
        );

        nav(
            renderer,
            layout.get(Id::NavSites).unwrap_or_default(),
            "Sites",
            page == Page::Sites || page == Page::Add,
            hover == Some(Id::NavSites),
            online.then_some(domains.len()),
        );
        nav(
            renderer,
            layout.get(Id::NavLock).unwrap_or_default(),
            "Protection lock",
            page == Page::Lock,
            hover == Some(Id::NavLock),
            None,
        );
        nav(
            renderer,
            layout.get(Id::NavSettings).unwrap_or_default(),
            "Settings",
            page == Page::Settings,
            hover == Some(Id::NavSettings),
            None,
        );

        // Footer status pill, the Linear-style workspace status.
        let pill = Rect::new(12.0, height - 58.0, SIDEBAR - 24.0, 34.0);
        renderer.fill_round(pill, 17.0, CARD);
        renderer.stroke_round(pill, 17.0, 1.0, BORDER);
        let status_color = if !online {
            DANGER
        } else if chip_ok {
            SUCCESS
        } else {
            TEXT_DIM
        };
        renderer.fill_round(Rect::new(26.0, height - 45.0, 8.0, 8.0), 4.0, status_color);
        renderer.text(
            Rect::new(42.0, height - 58.0, SIDEBAR - 60.0, 34.0),
            &chip,
            12.5,
            400,
            TEXT_DIM,
            Align::Left,
        );

        // ---- Header ------------------------------------------------------
        let title = match page {
            Page::Sites | Page::Add => "Blocked sites",
            Page::Lock => "Protection lock",
            Page::Settings => "Settings",
        };
        renderer.text(
            Rect::new(CONTENT_X, 64.0, width - CONTENT_X - 150.0, 30.0),
            title,
            20.0,
            600,
            TEXT,
            Align::Left,
        );
        if !detail.is_empty() {
            renderer.text(
                Rect::new(CONTENT_X, 98.0, width - CONTENT_X - 32.0, 20.0),
                &detail,
                12.5,
                400,
                TEXT_DIM,
                Align::Left,
            );
        }

        // ---- Window controls --------------------------------------------
        let zoomed = unsafe { IsZoomed(self.hwnd) }.as_bool();
        window_controls(renderer, &layout, hover, zoomed);

        // ---- Pages -------------------------------------------------------
        match page {
            Page::Sites | Page::Add => {
                if let Some(rect) = layout.get(Id::AddSite) {
                    button(renderer, rect, "Add site", true, hover == Some(Id::AddSite));
                }
                if let Some(rect) = layout.get(Id::Back) {
                    button(renderer, rect, "Back", false, hover == Some(Id::Back));
                }
                if let Some(rect) = layout.get(Id::DomainInput) {
                    field(
                        renderer,
                        rect,
                        &domain,
                        focused == Some(Id::DomainInput),
                        caret_on,
                        "Enter a domain",
                        false,
                        false,
                    );
                }
                if let Some(rect) = layout.get(Id::AddButton) {
                    button(renderer, rect, "Add", true, hover == Some(Id::AddButton));
                }
                if let Some(rect) = layout.get(Id::List) {
                    site_list(
                        renderer,
                        rect,
                        &domains,
                        selection,
                        scroll,
                        width,
                    );
                }
                if let Some(rect) = layout.get(Id::RemoveButton) {
                    button(
                        renderer,
                        rect,
                        "Remove selected",
                        false,
                        hover == Some(Id::RemoveButton),
                    );
                }
                if !online || domains.is_empty() {
                    renderer.text(
                        Rect::new(CONTENT_X, 210.0, width - CONTENT_X - 32.0, 24.0),
                        if online {
                            "No blocked sites yet"
                        } else {
                            "List unavailable"
                        },
                        13.5,
                        400,
                        TEXT_DIM,
                        Align::Left,
                    );
                }
            }
            Page::Lock => {
                if !online {
                    renderer.text(
                        Rect::new(CONTENT_X, 210.0, width - CONTENT_X - 32.0, 24.0),
                        "Service unavailable",
                        13.5,
                        400,
                        TEXT_DIM,
                        Align::Left,
                    );
                } else if let Some(pending) = pending.as_deref() {
                    renderer.text(
                        Rect::new(CONTENT_X, 186.0, width - CONTENT_X - 32.0, 28.0),
                        pending,
                        13.5,
                        500,
                        TEXT_ACTIVE,
                        Align::Left,
                    );
                    if let Some(rect) = layout.get(Id::CancelButton) {
                        button(
                            renderer,
                            rect,
                            "Cancel pending unlock",
                            false,
                            hover == Some(Id::CancelButton),
                        );
                    }
                } else if locked {
                    label(renderer, "Password or recovery code", 186.0, width);
                    if let Some(rect) = layout.get(Id::Password) {
                        field(
                            renderer,
                            rect,
                            &password,
                            focused == Some(Id::Password),
                            caret_on,
                            "Password or recovery code",
                            true,
                            false,
                        );
                    }
                    if let Some(rect) = layout.get(Id::UnlockButton) {
                        button(
                            renderer,
                            rect,
                            "Request unlock",
                            false,
                            hover == Some(Id::UnlockButton),
                        );
                    }
                } else {
                    label(renderer, "Password · 12 characters minimum", 186.0, width);
                    if let Some(rect) = layout.get(Id::Password) {
                        field(
                            renderer,
                            rect,
                            &password,
                            focused == Some(Id::Password),
                            caret_on,
                            "Password",
                            true,
                            false,
                        );
                    }
                    label(renderer, "Waiting period (minutes)", 262.0, width);
                    if let Some(rect) = layout.get(Id::Cooldown) {
                        field(
                            renderer,
                            rect,
                            &cooldown,
                            focused == Some(Id::Cooldown),
                            caret_on,
                            "25",
                            false,
                            false,
                        );
                    }
                    label(renderer, "End date (optional)", 338.0, width);
                    if let Some(rect) = layout.get(Id::DateField) {
                        field(
                            renderer,
                            rect,
                            &lock_date,
                            focused == Some(Id::DateField),
                            caret_on,
                            "YYYY-MM-DD",
                            false,
                            false,
                        );
                    }
                    if let Some(rect) = layout.get(Id::LockButton) {
                        button(
                            renderer,
                            rect,
                            "Apply lock",
                            true,
                            hover == Some(Id::LockButton),
                        );
                    }
                }
            }
            Page::Settings => {
                label(renderer, "Block page text", 186.0, width);
                if let Some(rect) = layout.get(Id::TextPath) {
                    field(
                        renderer,
                        rect,
                        &text_path,
                        false,
                        false,
                        "Choose a text file",
                        false,
                        true,
                    );
                }
                if let Some(rect) = layout.get(Id::Browse) {
                    button(renderer, rect, "Browse", false, hover == Some(Id::Browse));
                }
                if let Some(rect) = layout.get(Id::OpenText) {
                    button(renderer, rect, "Open", false, hover == Some(Id::OpenText));
                }
                if let Some(rect) = layout.get(Id::SaveText) {
                    button(renderer, rect, "Save", true, hover == Some(Id::SaveText));
                }
                if let Some(rect) = layout.get(Id::Toggle) {
                    toggle(
                        renderer,
                        rect,
                        open_on_block,
                        hover == Some(Id::Toggle),
                    );
                }
            }
        }

        renderer.end();
    }
}

fn label(renderer: &mut Renderer, text: &str, y: f32, width: f32) {
    renderer.text(
        Rect::new(CONTENT_X, y, width - CONTENT_X - 32.0, 18.0),
        text,
        12.5,
        400,
        TEXT_DIM,
        Align::Left,
    );
}

fn nav(
    renderer: &mut Renderer,
    rect: Rect,
    label: &str,
    active: bool,
    hover: bool,
    count: Option<usize>,
) {
    if rect.w <= 0.0 {
        return;
    }
    if active {
        renderer.fill_round(rect, 6.0, CARD);
        renderer.stroke_round(rect, 6.0, 1.0, BORDER_ACTIVE);
        renderer.fill_round(
            Rect::new(rect.x + 10.0, rect.y + (rect.h - 18.0) / 2.0, 2.0, 18.0),
            1.0,
            ACCENT,
        );
    } else if hover {
        renderer.fill_round(rect, 6.0, CARD_HOVER);
    }
    renderer.text(
        Rect::new(rect.x + 22.0, rect.y, rect.w - 60.0, rect.h),
        label,
        13.5,
        if active { 500 } else { 400 },
        if active { TEXT_ACTIVE } else { TEXT_DIM },
        Align::Left,
    );
    if let Some(count) = count {
        renderer.text(
            Rect::new(rect.x + rect.w - 48.0, rect.y, 34.0, rect.h),
            &count.to_string(),
            12.5,
            400,
            TEXT_DIM,
            Align::Right,
        );
    }
}

fn button(renderer: &mut Renderer, rect: Rect, label: &str, primary: bool, hover: bool) {
    if primary {
        renderer.fill_round(rect, 6.0, if hover { 0xFFEA_F04F } else { ACCENT });
        renderer.text(rect, label, 13.5, 500, BG, Align::Center);
    } else {
        renderer.fill_round(rect, 6.0, if hover { 0xFF1E_1F23 } else { CARD });
        renderer.stroke_round(rect, 6.0, 1.0, if hover { BORDER_ACTIVE } else { BORDER });
        renderer.text(rect, label, 13.5, 500, TEXT_ACTIVE, Align::Center);
    }
}

fn field(
    renderer: &mut Renderer,
    rect: Rect,
    edit: &Edit,
    focused: bool,
    caret_on: bool,
    placeholder: &str,
    masked: bool,
    readonly: bool,
) {
    renderer.fill_round(rect, 6.0, CARD);
    renderer.stroke_round(
        rect,
        6.0,
        1.0,
        if focused { BORDER_ACTIVE } else { BORDER },
    );
    let inner = Rect::new(rect.x + 12.0, rect.y, (rect.w - 24.0).max(1.0), rect.h);
    let display = if masked {
        "●".repeat(edit.text.chars().count())
    } else {
        edit.text.clone()
    };
    if display.is_empty() {
        renderer.text(
            inner,
            placeholder,
            13.5,
            400,
            TEXT_DIM,
            Align::Left,
        );
    } else {
        let caret_chars = edit.caret.min(display.chars().count());
        let prefix: String = display.chars().take(caret_chars).collect();
        let caret_x = renderer.measure(&prefix, 13.5, 400);
        let full_width = renderer.measure(&display, 13.5, 400);
        let scroll = (caret_x - inner.w + 2.0).max(0.0);
        renderer.push_clip(inner);
        renderer.text(
            Rect::new(
                inner.x - scroll,
                rect.y,
                full_width.max(inner.w) + 4.0,
                rect.h,
            ),
            &display,
            13.5,
            400,
            if readonly { TEXT_DIM } else { TEXT_ACTIVE },
            Align::Left,
        );
        if focused && caret_on {
            let caret = caret_x - scroll;
            if caret >= -1.0 {
                renderer.fill(
                    Rect::new(
                        inner.x + caret,
                        rect.y + (rect.h - 18.0) / 2.0,
                        1.0,
                        18.0,
                    ),
                    TEXT_ACTIVE,
                );
            }
        }
        renderer.pop_clip();
    }
}

fn toggle(renderer: &mut Renderer, rect: Rect, on: bool, hover: bool) {
    if hover {
        renderer.fill_round(rect, 6.0, CARD_HOVER);
    }
    renderer.text(
        Rect::new(rect.x, rect.y, rect.w - 70.0, rect.h),
        "Open text in Notepad when blocked",
        13.5,
        400,
        TEXT_ACTIVE,
        Align::Left,
    );
    let pill = Rect::new(rect.x + rect.w - 42.0, rect.y + (rect.h - 22.0) / 2.0, 42.0, 22.0);
    if on {
        renderer.fill_round(pill, 11.0, ACCENT);
        renderer.fill_round(
            Rect::new(pill.x + 21.0, pill.y + 3.0, 16.0, 16.0),
            8.0,
            BG,
        );
    } else {
        renderer.fill_round(pill, 11.0, CARD);
        renderer.stroke_round(pill, 11.0, 1.0, BORDER);
        renderer.fill_round(
            Rect::new(pill.x + 5.0, pill.y + 3.0, 16.0, 16.0),
            8.0,
            TEXT_DIM,
        );
    }
}

fn site_list(
    renderer: &mut Renderer,
    rect: Rect,
    domains: &[String],
    selection: Option<usize>,
    scroll: usize,
    width: f32,
) {
    renderer.fill_round(rect, 10.0, CARD);
    renderer.stroke_round(rect, 10.0, 1.0, BORDER);
    renderer.push_clip(rect.inset(1.0, 1.0));

    let first = scroll;
    let rows = (rect.h / ROW_H).floor() as usize;
    for index in first..(first + rows).min(domains.len()) {
        let Some(domain) = domains.get(index) else {
            continue;
        };
        let y = rect.y + (index - first) as f32 * ROW_H;
        if selection == Some(index) {
            renderer.fill_round(
                Rect::new(rect.x + 6.0, y + 4.0, rect.w - 12.0, ROW_H - 8.0),
                6.0,
                CARD_HOVER,
            );
            renderer.stroke_round(
                Rect::new(rect.x + 6.0, y + 4.0, rect.w - 12.0, ROW_H - 8.0),
                6.0,
                1.0,
                BORDER_ACTIVE,
            );
            renderer.fill_round(Rect::new(rect.x + 12.0, y + 13.0, 2.0, 18.0), 1.0, ACCENT);
        }
        renderer.text(
            Rect::new(rect.x + 22.0, y, rect.w - 22.0 - 24.0, ROW_H),
            domain,
            13.5,
            if selection == Some(index) { 500 } else { 400 },
            if selection == Some(index) {
                TEXT_ACTIVE
            } else {
                TEXT
            },
            Align::Left,
        );
        if index + 1 < domains.len() {
            renderer.hline(
                rect.x + 16.0,
                y + ROW_H,
                rect.w - 32.0,
                BORDER,
            );
        }
    }

    if domains.len() > rows && rows > 0 {
        let track_x = rect.x + rect.w - 7.0;
        renderer.fill_round(
            Rect::new(track_x, rect.y + 8.0, 3.0, rect.h - 16.0),
            1.5,
            0xFF20_2125,
        );
        let ratio = rows as f32 / domains.len() as f32;
        let thumb_h = ((rect.h - 16.0) * ratio).max(24.0);
        let max_scroll = domains.len().saturating_sub(rows) as f32;
        let progress = if max_scroll > 0.0 {
            scroll as f32 / max_scroll
        } else {
            0.0
        };
        renderer.fill_round(
            Rect::new(
                track_x,
                rect.y + 8.0 + (rect.h - 24.0 - thumb_h) * progress,
                3.0,
                thumb_h,
            ),
            1.5,
            0xFF3A_3D44,
        );
    }
    renderer.pop_clip();
    let _ = width;
}

fn window_controls(renderer: &mut Renderer, layout: &Layout, hover: Option<Id>, zoomed: bool) {
    for (id, kind) in [(Id::Min, 0), (Id::Max, 1), (Id::Close, 2)] {
        let Some(rect) = layout.get(id) else {
            continue;
        };
        let is_hover = hover == Some(id);
        if is_hover {
            renderer.fill(
                rect,
                if kind == 2 { DANGER_HOVER } else { 0xFF22_2428 },
            );
        }
        let color = if is_hover && kind == 2 {
            0xFFFF_FFFF
        } else {
            TEXT_DIM
        };
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        match kind {
            0 => renderer.hline(cx - 5.0, cy, 10.0, color),
            1 => {
                if zoomed {
                    let back = Rect::new(cx - 3.0, cy - 5.0, 8.0, 8.0);
                    outline(renderer, back, color);
                    let front = Rect::new(cx - 6.0, cy - 2.0, 8.0, 8.0);
                    renderer.fill(front, BG);
                    outline(renderer, front, color);
                } else {
                    outline(renderer, Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), color);
                }
            }
            _ => {
                renderer.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, 1.0, color);
                renderer.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, 1.0, color);
            }
        }
    }
}

fn outline(renderer: &mut Renderer, rect: Rect, color: u32) {
    renderer.line(rect.x, rect.y, rect.x + rect.w, rect.y, 1.0, color);
    renderer.line(rect.x + rect.w, rect.y, rect.x + rect.w, rect.y + rect.h, 1.0, color);
    renderer.line(rect.x + rect.w, rect.y + rect.h, rect.x, rect.y + rect.h, 1.0, color);
    renderer.line(rect.x, rect.y + rect.h, rect.x, rect.y, 1.0, color);
}
