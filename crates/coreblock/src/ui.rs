use std::cell::{Cell, RefCell};
use std::ptr;
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;

use coreblock_core::ipc::{LockResult, Request, StatusData, UnlockResult};
use coreblock_core::util::{format_duration, unix_now};
use native_windows_derive as nwd;
use native_windows_gui as nwg;
use nwd::NwgUi;
use nwg::NativeUi;
use windows_sys::Win32::Foundation::{FILETIME, HWND, RECT, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
use windows_sys::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    TzSpecificLocalTimeToSystemTime,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, IsWindow, SetWindowPos, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOZORDER,
};

mod paint;
mod shell;
mod theme;

use crate::client;
use shell::Shell;
use theme::BtnStyle;

#[derive(Default, NwgUi)]
pub struct CoreBlockUi {
    #[nwg_control(size: (980, 900), position: (260, 70), title: "CoreBlock", flags: "WINDOW|VISIBLE|MINIMIZE_BOX")]
    #[nwg_events(OnInit: [CoreBlockUi::init], OnWindowClose: [CoreBlockUi::hide_to_tray])]
    window: nwg::Window,

    #[nwg_resource(source_system: Some(nwg::OemIcon::WinLogo))]
    icon: nwg::Icon,

    // The custom shell must stay at the bottom of the z-order, so it is created
    // before every interactive control. `ExternCanvas` never dispatches paint
    // events, so frames are composed by the subclass registered in `theme`.
    // The parent is written out by hand because the derive treats top level
    // controls (the canvas) as parent-less.
    #[nwg_control(parent: Some(&data.window), position: (0, 0), size: (960, 860))]
    canvas: nwg::ExternCanvas,

    #[nwg_control(parent: window, interval: Duration::from_millis(16))]
    #[nwg_events(OnTimerTick: [CoreBlockUi::on_tick])]
    animation: nwg::AnimationTimer,

    #[nwg_control(parent: window, icon: Some(&data.icon), tip: Some("CoreBlock"))]
    #[nwg_events(MousePressLeftUp: [CoreBlockUi::show_window], OnContextMenu: [CoreBlockUi::show_menu])]
    tray: nwg::TrayNotification,

    #[nwg_control(parent: window, popup: true)]
    tray_menu: nwg::Menu,

    #[nwg_control(parent: tray_menu, text: "Göster")]
    #[nwg_events(OnMenuItemSelected: [CoreBlockUi::show_window])]
    tray_show: nwg::MenuItem,

    #[nwg_control(parent: tray_menu, text: "Arayüzü kapat (servis çalışmaya devam eder)")]
    #[nwg_events(OnMenuItemSelected: [CoreBlockUi::exit_ui])]
    tray_exit: nwg::MenuItem,

    #[nwg_control(parent: window)]
    #[nwg_events(OnNotice: [CoreBlockUi::on_status])]
    notice: nwg::Notice,

    #[nwg_control(parent: window, size: (100, 30))]
    domain_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (96, 36), text: "Ekle")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::add_domain])]
    add_button: nwg::Button,

    #[nwg_control(parent: window, size: (400, 200))]
    domain_list: nwg::ListBox<String>,

    #[nwg_control(parent: window, size: (150, 34), text: "Seçileni sil")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::remove_domain])]
    remove_button: nwg::Button,

    #[nwg_control(parent: window, size: (300, 34))]
    password_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (300, 34))]
    recovery_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (84, 34))]
    cooldown_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (220, 34))]
    lock_date_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (136, 36), text: "Kilitle")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::lock_now])]
    lock_button: nwg::Button,

    #[nwg_control(parent: window, size: (172, 36), text: "Kilit açma talebi")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::unlock_request])]
    unlock_button: nwg::Button,

    #[nwg_control(parent: window, size: (300, 32), text: "Bekleyen talebi iptal et")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::unlock_cancel])]
    cancel_button: nwg::Button,

    #[nwg_control(parent: window, size: (500, 34))]
    text_path_input: nwg::TextInput,

    #[nwg_control(parent: window, size: (94, 34), text: "Gözat")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::choose_text])]
    browse_button: nwg::Button,

    #[nwg_control(parent: window, size: (76, 34), text: "Aç")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::open_text])]
    open_text_button: nwg::Button,

    #[nwg_control(parent: window, size: (164, 34), text: "Metin ayarını kaydet")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::save_text])]
    save_text_button: nwg::Button,

    #[nwg_control(parent: window, size: (340, 24), text: "Engellenince metni Not Defteri'nde aç")]
    #[nwg_events(OnButtonClick: [CoreBlockUi::toggle_open_on_block])]
    toggle_button: nwg::Button,

    status_rx: RefCell<Option<Receiver<Result<StatusData, String>>>>,
    last_domains: RefCell<Vec<String>>,
    last_seq: Cell<u64>,
    first_status: Cell<bool>,
    last_notepad: Cell<i64>,
    tray_hint_shown: Cell<bool>,
    shell: RefCell<Shell>,
}

impl CoreBlockUi {
    fn init(&self) {
        self.first_status.set(true);
        self.password_input.set_password_char(Some('●'));
        self.recovery_input.set_password_char(Some('●'));
        self.cooldown_input.set_text("25");
        self.domain_input.set_placeholder_text(Some("ör. abc1.com"));
        self.lock_date_input
            .set_placeholder_text(Some("2026-12-31 (boş = süresiz)"));
        self.text_path_input.set_readonly(true);
        self.domain_list.set_visible(false);

        let window = hwnd_of(&self.window.handle);
        let canvas = hwnd_of(&self.canvas.handle);
        let mut client_area: RECT = unsafe { std::mem::zeroed() };
        if !window.is_null() {
            unsafe {
                GetClientRect(window, &mut client_area);
            }
        }
        let width = (client_area.right - client_area.left).max(820);
        let height = (client_area.bottom - client_area.top).max(660);
        if !canvas.is_null() {
            unsafe {
                SetWindowPos(canvas, HWND_BOTTOM, 0, 0, width, height, SWP_NOACTIVATE);
            }
        }

        let layout = shell::Layout::compute(width, height);
        self.place_controls(&layout);

        let fields = vec![
            hwnd_of(&self.domain_input.handle),
            hwnd_of(&self.password_input.handle),
            hwnd_of(&self.recovery_input.handle),
            hwnd_of(&self.cooldown_input.handle),
            hwnd_of(&self.lock_date_input.handle),
            hwnd_of(&self.text_path_input.handle),
        ];
        let listbox = hwnd_of(&self.domain_list.handle);
        {
            let mut shell = self.shell.borrow_mut();
            shell.resize(width, height);
            shell.view.version = "v1.0.0".to_string();
            shell.set_fields(fields.clone(), listbox);
        }

        if !window.is_null() && !canvas.is_null() {
            let buttons = [
                (hwnd_of(&self.add_button.handle), BtnStyle::Primary),
                (hwnd_of(&self.remove_button.handle), BtnStyle::Secondary),
                (hwnd_of(&self.lock_button.handle), BtnStyle::Primary),
                (hwnd_of(&self.unlock_button.handle), BtnStyle::Secondary),
                (hwnd_of(&self.cancel_button.handle), BtnStyle::Ghost),
                (hwnd_of(&self.browse_button.handle), BtnStyle::Secondary),
                (hwnd_of(&self.open_text_button.handle), BtnStyle::Secondary),
                (hwnd_of(&self.save_text_button.handle), BtnStyle::Primary),
                (hwnd_of(&self.toggle_button.handle), BtnStyle::Toggle),
            ];
            theme::install(window, canvas, &buttons, &fields, listbox);
            theme::set_toggle(self.shell.borrow().switch_position());
            theme::set_paint_target(self.shell.as_ptr());
        }

        self.domain_input.set_focus();

        let (tx, rx) = channel();
        *self.status_rx.borrow_mut() = Some(rx);
        let sender = self.notice.sender();
        thread::Builder::new()
            .name("cb-ui-poll".to_string())
            .spawn(move || loop {
                let status = client::status();
                if tx.send(status).is_err() {
                    break;
                }
                sender.notice();
                thread::sleep(Duration::from_secs(1));
            })
            .ok();

        self.animation.start();
    }

    fn place_controls(&self, layout: &shell::Layout) {
        // Controls are positioned in physical pixels so they stay aligned with
        // the canvas shell regardless of the monitor DPI scaling.
        macro_rules! place {
            ($control:expr, $area:expr) => {{
                let area = $area;
                let handle = hwnd_of(&$control.handle);
                if !handle.is_null() {
                    unsafe {
                        SetWindowPos(
                            handle,
                            ptr::null_mut(),
                            area.left,
                            area.top,
                            (area.right - area.left).max(1),
                            (area.bottom - area.top).max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }};
        }

        place!(self.domain_input, layout.domain_input);
        place!(self.add_button, layout.add_button);
        place!(self.domain_list, layout.domain_list);
        place!(self.remove_button, layout.remove_button);
        place!(self.password_input, layout.password_input);
        place!(self.recovery_input, layout.recovery_input);
        place!(self.cooldown_input, layout.cooldown_input);
        place!(self.lock_date_input, layout.date_input);
        place!(self.lock_button, layout.lock_button);
        place!(self.unlock_button, layout.unlock_button);
        place!(self.cancel_button, layout.cancel_button);
        place!(self.text_path_input, layout.path_input);
        place!(self.browse_button, layout.browse_button);
        place!(self.open_text_button, layout.open_button);
        place!(self.save_text_button, layout.save_button);
        place!(self.toggle_button, layout.toggle);
    }

    fn window_alive(&self) -> bool {
        let handle = hwnd_of(&self.window.handle);
        !handle.is_null() && unsafe { IsWindow(handle) } != 0
    }

    fn canvas_alive(&self) -> bool {
        let handle = hwnd_of(&self.canvas.handle);
        !handle.is_null() && unsafe { IsWindow(handle) } != 0
    }

    fn refresh_canvas(&self) {
        if self.canvas_alive() {
            self.canvas.invalidate();
        }
    }

    fn on_tick(&self) {
        if !self.window_alive() {
            return;
        }
        let toggle = self.shell.borrow_mut().tick();
        if let Some(value) = toggle {
            theme::set_toggle(value);
            let handle = hwnd_of(&self.toggle_button.handle);
            if !handle.is_null() {
                unsafe {
                    InvalidateRect(handle, ptr::null(), 0);
                }
            }
        }
        self.refresh_canvas();
    }

    fn on_status(&self) {
        let received = {
            let guard = self.status_rx.borrow();
            let Some(rx) = guard.as_ref() else {
                return;
            };
            let mut latest = None;
            while let Ok(item) = rx.try_recv() {
                latest = Some(item);
            }
            latest
        };

        match received {
            Some(Ok(status)) => self.apply_status(status),
            Some(Err(err)) => self.apply_error(&err),
            None => {}
        }
    }

    fn apply_error(&self, err: &str) {
        {
            let mut shell = self.shell.borrow_mut();
            shell.view.service_error = Some(err.to_string());
            shell.view.chip_ok = false;
            shell.view.chip = "Bağlantı yok".to_string();
            shell.view.policy = "bilinmiyor".to_string();
        }
        self.refresh_canvas();
    }

    fn apply_status(&self, status: StatusData) {
        let first = self.first_status.replace(false);
        let previous_seq = self.last_seq.replace(status.block_seq);
        let new_block = !first && status.block_seq > previous_seq;
        let blocked_domain = if new_block {
            status.last_block_domain.clone()
        } else {
            None
        };

        let domains = status.domains.clone();
        let domains_changed = {
            let last = self.last_domains.borrow();
            last.as_slice() != domains.as_slice()
        };

        {
            let mut shell = self.shell.borrow_mut();
            let view = &mut shell.view;

            view.version = version_text(&status.version);
            view.chip_ok = true;
            view.chip = if status.policy_applied {
                "Koruma etkin".to_string()
            } else {
                "Politika bekliyor".to_string()
            };
            view.proxy = format!("127.0.0.1:{}", status.proxy_port);
            view.policy = if status.policy_applied {
                "uygulandı".to_string()
            } else {
                "bekliyor".to_string()
            };
            view.service_error = None;
            view.warning = status.warning.clone();
            view.blocked_total = status.blocked_total;
            view.domains = domains.len();
            view.upstream = upstream_text(status.upstream_active.as_deref());
            view.last_domain = status
                .last_block_domain
                .clone()
                .unwrap_or_else(|| "Henüz engelleme yok".to_string());
            view.last_time = if status.last_block_at > 0 {
                format!("Son: {}", format_ts(status.last_block_at))
            } else {
                "Koruma izlemede".to_string()
            };
            view.locked = status.locked;
            view.open_on_block = status.open_on_block;
            view.text_state = text_state(status.text_path.as_deref(), status.text_exists);
            view.lock_state = lock_state(&status);

            view.pending = match (status.pending_remaining, status.pending_unlock_at) {
                (Some(remaining), Some(at)) if status.locked => {
                    let total = (status.cooldown_minutes.max(1) as f32) * 60.0;
                    view.pending_progress =
                        (1.0 - (remaining.max(0) as f32 / total)).clamp(0.0, 1.0);
                    Some(format!(
                        "Kilit açma talebi açık. {} sonra otomatik açılacak ({}). İptal edebilirsin.",
                        format_duration(remaining),
                        format_ts(at)
                    ))
                }
                _ => {
                    view.pending_progress = 0.0;
                    None
                }
            };

            if let Some(domain) = blocked_domain.as_deref() {
                shell.toast(domain);
            }
        }

        if domains_changed {
            let selected = self.domain_list.selection();
            self.domain_list.set_collection(domains.clone());
            if !domains.is_empty() {
                self.domain_list
                    .set_selection(Some(selected.unwrap_or(0).min(domains.len() - 1)));
            }
            self.domain_list.set_visible(!domains.is_empty());
            *self.last_domains.borrow_mut() = domains;
        }

        let text_path = status.text_path.clone().unwrap_or_default();
        if self.text_path_input.text() != text_path {
            self.text_path_input.set_text(&text_path);
        }

        if let Some(domain) = blocked_domain.as_deref() {
            self.tray.show(
                &format!("{domain} engellendi"),
                Some("CoreBlock"),
                Some(nwg::TrayNotificationFlags::WARNING_ICON),
                Some(&self.icon),
            );
            if status.open_on_block {
                self.open_notepad(status.text_path.as_deref());
            }
        }

        self.refresh_canvas();
    }

    fn toggle_open_on_block(&self) {
        let current = self.shell.borrow().view.open_on_block;
        let next = !current;
        self.shell.borrow_mut().view.open_on_block = next;

        let path = {
            let text = self.text_path_input.text();
            let text = text.trim().to_string();
            if text.is_empty() || !std::path::Path::new(&text).is_file() {
                None
            } else {
                Some(text)
            }
        };

        match client::request(&Request::SetText {
            path,
            open_on_block: next,
        }) {
            Ok(response) if response.ok => self.refresh_now(),
            Ok(response) => {
                self.shell.borrow_mut().view.open_on_block = current;
                self.show_error(
                    "Engel metni",
                    response.error.as_deref().unwrap_or("Bilinmeyen hata."),
                );
            }
            Err(err) => {
                self.shell.borrow_mut().view.open_on_block = current;
                self.show_error("Servise ulaşılamadı", &err);
            }
        }
    }

    fn add_domain(&self) {
        let input = self.domain_input.text();
        if input.trim().is_empty() {
            self.show_error("Ekleme", "Bir alan adı yaz (ör. abc1.com).");
            return;
        }
        match client::request(&Request::Add { domain: input }) {
            Ok(response) if response.ok => {
                self.domain_input.set_text("");
                self.domain_input.set_focus();
                self.refresh_now();
            }
            Ok(response) => self.show_error(
                "Eklenemedi",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn remove_domain(&self) {
        let Some(index) = self.domain_list.selection() else {
            self.show_error("Silme", "Önce listeden bir alan adı seç.");
            return;
        };
        let domain = {
            let collection = self.domain_list.collection();
            collection.get(index).cloned()
        };
        let Some(domain) = domain else {
            self.show_error("Silme", "Seçili alan adı okunamadı.");
            return;
        };

        let password = self.password_input.text();
        let password = if password.trim().is_empty() {
            None
        } else {
            Some(password)
        };
        match client::request(&Request::Remove { domain, password }) {
            Ok(response) if response.ok => self.refresh_now(),
            Ok(response) => self.show_error(
                "Silinemedi",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn lock_now(&self) {
        let password = self.password_input.text();
        if password.chars().count() < 12 {
            self.show_error("Kilit", "Şifre en az 12 karakter olmalı.");
            return;
        }

        let cooldown = match self.cooldown_input.text().trim() {
            "" => 25,
            value => match value.parse::<u32>() {
                Ok(value) if value <= 1440 => value,
                _ => {
                    self.show_error(
                        "Kilit",
                        "Bekleme süresi 0 ile 1440 dakika arasında olmalı.",
                    );
                    return;
                }
            },
        };

        let until = match parse_lock_until(&self.lock_date_input.text()) {
            Ok(value) => value,
            Err(err) => {
                self.show_error("Kilit", &err);
                return;
            }
        };

        let recovery = {
            let text = self.recovery_input.text();
            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        };

        let request = Request::Lock {
            until,
            password,
            cooldown_minutes: cooldown,
            recovery_code: recovery,
        };
        match client::request(&request) {
            Ok(response) if response.ok => match serde_json::from_value::<LockResult>(response.data) {
                Ok(result) => {
                    self.password_input.set_text("");
                    self.recovery_input.set_text("");
                    self.refresh_now();
                    let until_text = result
                        .unlock_at
                        .map(format_ts)
                        .unwrap_or_else(|| "süresiz".to_string());
                    nwg::modal_info_message(
                        &self.window,
                        "Kilit etkinleştirildi",
                        &format!(
                            "Kilit etkinleştirildi.\n\nKurtarma kodu: {}\n\nBu kodu şimdi güvenli bir yere yaz. Kod yalnızca bir kez kullanılabilir.\n\nEn erken açılma: {}\nBekleme süresi: {} dakika",
                            result.recovery_code, until_text, cooldown
                        ),
                    );
                }
                Err(err) => self.show_error("Kilit", &format!("Sonuç okunamadı: {err}")),
            },
            Ok(response) => self.show_error(
                "Kilit kurulamadı",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn unlock_request(&self) {
        let password = self.password_input.text();
        if password.trim().is_empty() {
            self.show_error(
                "Kilit açma",
                "Kilit bölümündeki şifre veya kurtarma kodunu gir.",
            );
            return;
        }
        match client::request(&Request::UnlockRequest { password }) {
            Ok(response) if response.ok => match serde_json::from_value::<UnlockResult>(response.data)
            {
                Ok(result) => {
                    self.password_input.set_text("");
                    self.refresh_now();
                    nwg::modal_info_message(
                        &self.window,
                        "Kilit açma talebi",
                        &format!(
                            "Talep alındı. Kilit {} sonra otomatik açılacak ({}).\n\nBu süre içinde 'Bekleyen talebi iptal et' ile vazgeçebilirsin.",
                            format_duration(result.remaining_secs),
                            format_ts(result.unlock_at)
                        ),
                    );
                }
                Err(err) => self.show_error("Kilit açma", &format!("Sonuç okunamadı: {err}")),
            },
            Ok(response) => self.show_error(
                "Kilit açma",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn unlock_cancel(&self) {
        match client::request(&Request::UnlockCancel) {
            Ok(response) if response.ok => {
                self.refresh_now();
                self.show_info("Kilit açma", "Kilit açma talebi iptal edildi.");
            }
            Ok(response) => self.show_error(
                "Kilit açma",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn choose_text(&self) {
        let mut dialog = nwg::FileDialog::default();
        if let Err(err) = nwg::FileDialog::builder()
            .title("Engel metni dosyası seç")
            .action(nwg::FileDialogAction::Open)
            .filters("Metin (*.txt)|Tüm dosyalar (*.*)")
            .build(&mut dialog)
        {
            self.show_error("Dosya seçimi", &format!("Pencere açılamadı: {err}"));
            return;
        }
        if dialog.run(Some(&self.window)) {
            if let Ok(path) = dialog.get_selected_item() {
                self.text_path_input.set_text(&path.to_string_lossy());
                self.show_info(
                    "Engel metni",
                    "Dosya seçildi. Ayarları uygulamak için 'Metin ayarını kaydet' düğmesine bas.",
                );
            }
        }
    }

    fn save_text(&self) {
        let path = self.text_path_input.text();
        if path.trim().is_empty() {
            self.show_error("Engel metni", "Önce bir metin dosyası seç.");
            return;
        }
        let open = self.shell.borrow().view.open_on_block;
        match client::request(&Request::SetText {
            path: Some(path),
            open_on_block: open,
        }) {
            Ok(response) if response.ok => {
                self.refresh_now();
                self.show_info("Engel metni", "Metin ayarı kaydedildi.");
            }
            Ok(response) => self.show_error(
                "Engel metni",
                response.error.as_deref().unwrap_or("Bilinmeyen hata."),
            ),
            Err(err) => self.show_error("Servise ulaşılamadı", &err),
        }
    }

    fn open_text(&self) {
        let path = self.text_path_input.text();
        if path.trim().is_empty() {
            self.show_error("Engel metni", "Önce bir metin dosyası seç.");
            return;
        }
        if !std::path::Path::new(&path).is_file() {
            self.show_error("Engel metni", "Metin dosyası bulunamadı.");
            return;
        }
        if let Err(err) = Command::new("notepad.exe").arg(&path).spawn() {
            self.show_error("Engel metni", &format!("Not Defteri açılamadı: {err}"));
        }
    }

    fn hide_to_tray(&self) {
        self.window.set_visible(false);
        if !self.tray_hint_shown.replace(true) {
            self.tray.show(
                "CoreBlock arka planda çalışıyor. Simgeye tıklayarak arayüzü açabilirsin.",
                Some("CoreBlock"),
                Some(nwg::TrayNotificationFlags::INFO_ICON),
                Some(&self.icon),
            );
        }
    }

    fn show_window(&self) {
        self.window.set_visible(true);
        self.window.set_focus();
        self.refresh_canvas();
    }

    fn show_menu(&self) {
        let (x, y) = nwg::GlobalCursor::position();
        self.tray_menu.popup(x, y);
    }

    fn exit_ui(&self) {
        nwg::stop_thread_dispatch();
    }

    fn refresh_now(&self) {
        match client::status() {
            Ok(status) => self.apply_status(status),
            Err(err) => self.apply_error(&err),
        }
    }

    fn open_notepad(&self, path: Option<&str>) {
        let Some(path) = path else {
            return;
        };
        if !std::path::Path::new(path).is_file() {
            return;
        }
        let now = unix_now();
        if now - self.last_notepad.get() < 15 {
            return;
        }
        self.last_notepad.set(now);
        let _ = Command::new("notepad.exe").arg(path).spawn();
    }

    fn show_error(&self, title: &str, message: &str) {
        nwg::modal_error_message(&self.window, title, message);
    }

    fn show_info(&self, title: &str, message: &str) {
        nwg::modal_info_message(&self.window, title, message);
    }
}

fn hwnd_of(handle: &nwg::ControlHandle) -> HWND {
    handle.hwnd().unwrap_or(ptr::null_mut()) as HWND
}

fn version_text(version: &str) -> String {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        "v1.0.0".to_string()
    } else if trimmed.starts_with('v') || trimmed.starts_with('V') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn upstream_text(active: Option<&str>) -> String {
    match active {
        Some(value) => match value.strip_prefix("shroudly:") {
            Some(addr) => format!("Shroudly SOCKS5 · {addr}"),
            None if value == "direct" => "Doğrudan bağlantı".to_string(),
            None => value.to_string(),
        },
        None => "Bilinmiyor".to_string(),
    }
}

fn text_state(path: Option<&str>, exists: bool) -> String {
    match (path, exists) {
        (Some(path), true) => {
            let name = std::path::Path::new(path)
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string());
            format!("Metin dosyası hazır: {name}")
        }
        (Some(_), false) => {
            "Metin dosyası bulunamadı; varsayılan engel sayfası kullanılır.".to_string()
        }
        (None, _) => "Metin seçilmedi; varsayılan engel sayfası kullanılır.".to_string(),
    }
}

fn lock_state(status: &StatusData) -> String {
    if !status.locked {
        return "Kilit açık. İstediğin zaman alan adı ekleyip çıkarabilirsin.".to_string();
    }
    let mut text = String::new();
    match status.locked_until {
        Some(until) if until > status.now => text.push_str(&format!(
            "Kilit etkin. En erken açılma {} ({} kaldı).",
            format_ts(until),
            format_duration(until - status.now)
        )),
        Some(_) => {
            text.push_str("Kilit etkin. Tarih kilidi doldu; açmak için şifreyle talep başlat.")
        }
        None => text.push_str("Süresiz kilit etkin; şifre ve bekleme süresiyle açılır."),
    }
    text.push_str(&format!("\nBekleme süresi {} dk.", status.cooldown_minutes));
    if status.recovery_available {
        text.push_str(" Kurtarma kodu hazır.");
    }
    text
}

fn parse_lock_until(input: &str) -> Result<Option<i64>, String> {
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }

    let mut parts = text.split('-');
    let year = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1970..=2100).contains(value))
        .ok_or_else(|| "Yıl 1970-2100 arasında olmalı.".to_string())?;
    let month = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1..=12).contains(value))
        .ok_or_else(|| "Ay 01-12 arasında olmalı.".to_string())?;
    let day = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1..=days_in_month(year, month)).contains(value))
        .ok_or_else(|| "Gün bu ay için geçersiz.".to_string())?;
    if parts.next().is_some() {
        return Err("Tarih YYYY-AA-GG biçiminde olmalı (ör. 2026-12-31).".to_string());
    }

    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDayOfWeek: 0,
        wDay: day,
        wHour: 23,
        wMinute: 59,
        wSecond: 59,
        wMilliseconds: 0,
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    if unsafe { TzSpecificLocalTimeToSystemTime(ptr::null(), &local, &mut utc) } == 0 {
        return Err("Tarih yerel saate çevrilemedi.".to_string());
    }
    let mut file_time: FILETIME = unsafe { std::mem::zeroed() };
    if unsafe { SystemTimeToFileTime(&utc, &mut file_time) } == 0 {
        return Err("Tarih dönüştürülemedi.".to_string());
    }
    let ticks = ((file_time.dwHighDateTime as u64) << 32) | file_time.dwLowDateTime as u64;
    let seconds = (ticks / 10_000_000) as i64 - 11_644_473_600;
    Ok(Some(seconds))
}

fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn format_ts(ts: i64) -> String {
    if ts <= 0 {
        return "-".to_string();
    }
    let ticks = (ts as u64 + 11_644_473_600) * 10_000_000;
    let file_time = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    if unsafe { FileTimeToSystemTime(&file_time, &mut utc) } == 0 {
        return ts.to_string();
    }
    if unsafe { SystemTimeToTzSpecificLocalTime(ptr::null(), &utc, &mut local) } == 0 {
        return ts.to_string();
    }
    format!(
        "{:02}.{:02}.{:04} {:02}:{:02}",
        local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute
    )
}

pub fn run() {
    if nwg::init().is_err() {
        eprintln!("CoreBlock arayüzü başlatılamadı.");
        return;
    }
    let _ui = match CoreBlockUi::build_ui(Default::default()) {
        Ok(ui) => ui,
        Err(err) => {
            eprintln!("CoreBlock arayüzü oluşturulamadı: {err}");
            return;
        }
    };
    nwg::dispatch_thread_events();
}
