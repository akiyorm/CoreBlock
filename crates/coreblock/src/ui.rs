use std::ptr;
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use coreblock_core::ipc::{Request, Response, StatusData, UnlockResult};
use coreblock_core::util::{format_duration, unix_now};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient,
    UpdateWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VIRTUAL_KEY, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW, IsZoomed,
    KillTimer, LoadCursorW, LoadIconW, MessageBoxW, PostMessageW, RegisterClassW, SendMessageW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCAPTION, HTCLIENT,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW,
    IDC_IBEAM, IDI_APPLICATION, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MF_SEPARATOR, MF_STRING,
    MINMAXINFO, MSG, NCCALCSIZE_PARAMS, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CHAR, WM_CLOSE,
    WM_DPICHANGED, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST, WM_NULL, WM_PAINT, WM_SETFOCUS, WM_SETCURSOR, WM_SIZE, WM_SYSCOMMAND, WM_TIMER,
    WINDOW_EX_STYLE, WNDCLASSW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

mod d2d;
mod draw;

use crate::client;
use d2d::{Rect, Renderer};

pub(super) const LOGICAL_W: i32 = 1120;
pub(super) const LOGICAL_H: i32 = 720;
pub(super) const SIDEBAR: f32 = 240.0;
pub(super) const CONTENT_X: f32 = 272.0;
pub(super) const HEADER_DIVIDER: f32 = 132.0;
pub(super) const TITLEBAR: f32 = 40.0;
pub(super) const ROW_H: f32 = 44.0;

pub(super) const BG: u32 = 0xFF14_1517;
pub(super) const SIDEBAR_BG: u32 = 0xFF0E_0F11;
pub(super) const CARD: u32 = 0xFF1A_1B1E;
pub(super) const CARD_HOVER: u32 = 0xFF17_181B;
pub(super) const BORDER: u32 = 0xFF22_2428;
pub(super) const BORDER_ACTIVE: u32 = 0xFF32_353B;
pub(super) const TEXT: u32 = 0xFFF3_F4F6;
pub(super) const TEXT_ACTIVE: u32 = 0xFFE5_E7EB;
pub(super) const TEXT_DIM: u32 = 0xFF8B_909A;
pub(super) const ACCENT: u32 = 0xFFE4_F222;
pub(super) const SUCCESS: u32 = 0xFF27_A644;
pub(super) const DANGER: u32 = 0xFFEB_5757;
pub(super) const DANGER_HOVER: u32 = 0xFFE8_1123;

const CMD_STATUS: u32 = WM_APP + 1;
const CMD_TRAY: u32 = WM_APP + 2;
const TIMER_CARET: usize = 1;
const TRAY_ID: u32 = 1;
const WM_MOUSELEAVE_EVENT: u32 = 0x02A3;

fn low_word(value: isize) -> i32 {
    (value as u32 & 0xFFFF) as u16 as i16 as i32
}

fn high_word(value: isize) -> i32 {
    ((value as u32 >> 16) & 0xFFFF) as u16 as i16 as i32
}

#[derive(Default, Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum Page {
    #[default]
    Sites,
    Add,
    Lock,
    Settings,
}

#[derive(Default, PartialEq, Clone)]
pub(super) struct View {
    pub chip: String,
    pub online: bool,
    pub chip_ok: bool,
    pub locked: bool,
    pub open_on_block: bool,
    pub pending: Option<String>,
    pub detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Id {
    NavSites,
    NavLock,
    NavSettings,
    AddSite,
    Back,
    DomainInput,
    AddButton,
    List,
    RemoveButton,
    Password,
    Cooldown,
    DateField,
    LockButton,
    UnlockButton,
    CancelButton,
    TextPath,
    Browse,
    OpenText,
    SaveText,
    Toggle,
    Min,
    Max,
    Close,
}

#[derive(Default, Clone)]
pub(super) struct Edit {
    pub text: String,
    /// Caret position measured in characters, not bytes.
    pub caret: usize,
}

impl Edit {
    fn with_text(text: &str) -> Self {
        Self {
            text: text.into(),
            caret: text.chars().count(),
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.caret = 0;
    }

    fn byte_at(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    fn insert(&mut self, ch: char) {
        let at = self.byte_at(self.caret);
        self.text.insert(at, ch);
        self.caret += 1;
    }

    fn backspace(&mut self) {
        if self.caret == 0 {
            return;
        }
        let start = self.byte_at(self.caret - 1);
        let end = self.byte_at(self.caret);
        self.text.replace_range(start..end, "");
        self.caret -= 1;
    }

    fn delete(&mut self) {
        let len = self.text.chars().count();
        if self.caret >= len {
            return;
        }
        let start = self.byte_at(self.caret);
        let end = self.byte_at(self.caret + 1);
        self.text.replace_range(start..end, "");
    }

    fn left(&mut self) {
        self.caret = self.caret.saturating_sub(1);
    }

    fn right(&mut self) {
        self.caret = (self.caret + 1).min(self.text.chars().count());
    }

    fn home(&mut self) {
        self.caret = 0;
    }

    fn end(&mut self) {
        self.caret = self.text.chars().count();
    }

    fn paste(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            self.insert(ch);
        }
    }
}

pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub items: Vec<(Id, Rect)>,
}

impl Layout {
    pub fn get(&self, id: Id) -> Option<Rect> {
        self.items
            .iter()
            .find_map(|(item, rect)| (*item == id).then_some(*rect))
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Id> {
        self.items
            .iter()
            .find_map(|(id, rect)| rect.contains(x, y).then_some(*id))
    }
}

enum UiResult {
    Status(Result<StatusData, String>),
    Completed(Request, Result<Response, String>),
    FileError(String),
    Disabled(Result<(), String>),
}

enum Work {
    Request(Request),
    Open(String),
    Disable,
}

pub struct App {
    hwnd: HWND,
    pub page: Page,
    pub view: View,
    pub domains: Vec<String>,
    pub selection: Option<usize>,
    pub scroll: usize,
    pub domain: Edit,
    pub password: Edit,
    pub cooldown: Edit,
    pub lock_date: Edit,
    pub text_path: Edit,
    pub focused: Option<Id>,
    pub hover: Option<Id>,
    pressed: Option<Id>,
    pub caret_on: bool,
    draft_path: Option<String>,
    last_instance: i64,
    last_seq: u64,
    first_status: bool,
    last_notepad: i64,
    tray_hint_shown: bool,
    tray_added: bool,
    renderer: Option<Renderer>,
    status_rx: Receiver<UiResult>,
    status_tx: Sender<UiResult>,
    work: SyncSender<Work>,
    jobs: Option<Receiver<Work>>,
    pub dpi: f32,
    pub client_px: (i32, i32),
}

impl App {
    fn new(
        status_rx: Receiver<UiResult>,
        status_tx: Sender<UiResult>,
        work: SyncSender<Work>,
        jobs: Receiver<Work>,
    ) -> Self {
        Self {
            hwnd: HWND(ptr::null_mut()),
            page: Page::Sites,
            view: View {
                chip: "Connecting…".into(),
                ..Default::default()
            },
            domains: Vec::new(),
            selection: None,
            scroll: 0,
            domain: Edit::default(),
            password: Edit::default(),
            cooldown: Edit::with_text("25"),
            lock_date: Edit::default(),
            text_path: Edit::default(),
            focused: None,
            hover: None,
            pressed: None,
            caret_on: true,
            draft_path: None,
            last_instance: 0,
            last_seq: 0,
            first_status: true,
            last_notepad: 0,
            tray_hint_shown: false,
            tray_added: false,
            renderer: None,
            status_rx,
            status_tx,
            work,
            jobs: Some(jobs),
            dpi: 1.0,
            client_px: (1, 1),
        }
    }

    pub fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    fn logical_width(&self) -> f32 {
        self.client_px.0 as f32 / self.scale()
    }

    fn logical_height(&self) -> f32 {
        self.client_px.1 as f32 / self.scale()
    }

    fn sites(&self) -> bool {
        matches!(self.page, Page::Sites | Page::Add)
    }

    fn adding(&self) -> bool {
        self.page == Page::Add
    }

    fn lock_page(&self) -> bool {
        self.page == Page::Lock && self.view.online
    }

    fn setup(&self) -> bool {
        self.lock_page() && !self.view.locked
    }

    fn unlock(&self) -> bool {
        self.lock_page() && self.view.locked && self.view.pending.is_none()
    }

    fn settings(&self) -> bool {
        self.page == Page::Settings
    }

    fn list_visible(&self) -> bool {
        self.sites() && self.view.online && !self.domains.is_empty()
    }

    fn inputs_visible(&self) -> Vec<Id> {
        let mut ids = Vec::new();
        if self.adding() {
            ids.push(Id::DomainInput);
        }
        if self.setup() || self.unlock() {
            ids.push(Id::Password);
        }
        if self.setup() {
            ids.push(Id::Cooldown);
            ids.push(Id::DateField);
        }
        if self.settings() {
            ids.push(Id::TextPath);
        }
        ids
    }

    pub fn input(&self, id: Id) -> &Edit {
        match id {
            Id::DomainInput => &self.domain,
            Id::Password => &self.password,
            Id::Cooldown => &self.cooldown,
            Id::DateField => &self.lock_date,
            Id::TextPath => &self.text_path,
            _ => &self.domain,
        }
    }

    fn input_mut(&mut self, id: Id) -> Option<&mut Edit> {
        match id {
            Id::DomainInput => Some(&mut self.domain),
            Id::Password => Some(&mut self.password),
            Id::Cooldown => Some(&mut self.cooldown),
            Id::DateField => Some(&mut self.lock_date),
            Id::TextPath => Some(&mut self.text_path),
            _ => None,
        }
    }

    pub fn masked(id: Id) -> bool {
        id == Id::Password
    }

    pub fn readonly(id: Id) -> bool {
        id == Id::TextPath
    }

    pub(super) fn layout(&self) -> Layout {
        let w = self.logical_width().max(320.0);
        let h = self.logical_height().max(240.0);
        let content_w = (w - CONTENT_X - 32.0).max(120.0);
        let x = CONTENT_X;
        let mut items = Vec::new();

        // Window controls live in the integrated title bar.
        items.push((Id::Min, Rect::new(w - 138.0, 0.0, 46.0, TITLEBAR)));
        items.push((Id::Max, Rect::new(w - 92.0, 0.0, 46.0, TITLEBAR)));
        items.push((Id::Close, Rect::new(w - 46.0, 0.0, 46.0, TITLEBAR)));

        items.push((Id::NavSites, Rect::new(12.0, 108.0, SIDEBAR - 24.0, 40.0)));
        items.push((Id::NavLock, Rect::new(12.0, 154.0, SIDEBAR - 24.0, 40.0)));
        items.push((Id::NavSettings, Rect::new(12.0, 200.0, SIDEBAR - 24.0, 40.0)));

        if self.sites() {
            if self.adding() {
                items.push((Id::Back, Rect::new(x + content_w - 96.0, 64.0, 96.0, 38.0)));
            } else if self.view.online {
                items.push((
                    Id::AddSite,
                    Rect::new(x + content_w - 128.0, 64.0, 128.0, 38.0),
                ));
            }
        }

        if self.adding() {
            items.push((
                Id::DomainInput,
                Rect::new(x, 152.0, content_w - 104.0, 40.0),
            ));
            items.push((
                Id::AddButton,
                Rect::new(x + content_w - 96.0, 152.0, 96.0, 40.0),
            ));
        }

        if self.list_visible() {
            let top = if self.adding() { 212.0 } else { 152.0 };
            items.push((Id::List, Rect::new(x, top, content_w, 640.0 - top)));
            items.push((Id::RemoveButton, Rect::new(x, 656.0, 160.0, 40.0)));
        }

        if self.setup() {
            items.push((Id::Password, Rect::new(x, 210.0, content_w, 40.0)));
            items.push((Id::Cooldown, Rect::new(x, 286.0, 140.0, 40.0)));
            items.push((Id::DateField, Rect::new(x, 362.0, content_w, 40.0)));
            items.push((Id::LockButton, Rect::new(x, 422.0, 132.0, 42.0)));
        } else if self.unlock() {
            items.push((Id::Password, Rect::new(x, 210.0, content_w, 40.0)));
            items.push((Id::UnlockButton, Rect::new(x, 266.0, 180.0, 42.0)));
        } else if self.lock_page() && self.view.pending.is_some() {
            items.push((Id::CancelButton, Rect::new(x, 246.0, 210.0, 42.0)));
        }

        if self.settings() {
            items.push((Id::TextPath, Rect::new(x, 210.0, content_w, 40.0)));
            items.push((Id::Browse, Rect::new(x, 266.0, 104.0, 38.0)));
            items.push((Id::OpenText, Rect::new(x + 112.0, 266.0, 92.0, 38.0)));
            items.push((Id::SaveText, Rect::new(x + 212.0, 266.0, 108.0, 38.0)));
            items.push((Id::Toggle, Rect::new(x, 346.0, content_w, 42.0)));
        }

        Layout {
            width: w,
            height: h,
            items,
        }
    }

    pub fn visible_rows(&self) -> usize {
        self.layout()
            .get(Id::List)
            .map(|rect| (rect.h / ROW_H).floor().max(1.0) as usize)
            .unwrap_or(0)
    }

    fn clamp_scroll(&mut self) {
        let rows = self.visible_rows();
        let max = self.domains.len().saturating_sub(rows);
        self.scroll = self.scroll.min(max);
    }

    fn navigate(&mut self, page: Page) {
        if self.page == Page::Lock && page != Page::Lock {
            self.password.clear();
            self.focused = None;
        }
        self.page = page;
        self.invalidate();
    }

    fn invalidate(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let scale = self.scale();
        (
            low_word(lparam.0) as f32 / scale,
            high_word(lparam.0) as f32 / scale,
        )
    }

    fn hit(&self, x: f32, y: f32) -> Option<Id> {
        self.layout().hit(x, y)
    }

    fn focus_input(&mut self, id: Id, x: f32) {
        let Some(rect) = self.layout().get(id) else {
            return;
        };
        let edit = self.input(id).clone();
        let text = self.display_text(id, &edit);
        let target = (x - rect.x - 12.0).max(0.0);
        let mut caret = 0;
        let mut width = 0.0;
        let Some(renderer) = self.renderer.as_mut() else {
            self.focused = Some(id);
            return;
        };
        for (index, ch) in text.chars().enumerate() {
            let step = renderer.measure(&ch.to_string(), 13.5, 400);
            if width + step * 0.5 >= target {
                break;
            }
            width += step;
            caret = index + 1;
        }
        if let Some(edit) = self.input_mut(id) {
            edit.caret = caret;
        }
        self.focused = Some(id);
        self.caret_on = true;
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
            SetTimer(Some(self.hwnd), TIMER_CARET, 530, None);
        }
        self.invalidate();
    }

    fn blur(&mut self) {
        if self.focused.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
            }
            self.invalidate();
        }
    }

    pub fn display_text(&self, id: Id, edit: &Edit) -> String {
        if Self::masked(id) {
            "●".repeat(edit.text.chars().count())
        } else {
            edit.text.clone()
        }
    }

    fn activate(&mut self, id: Id, x: f32) {
        match id {
            Id::NavSites => {
                self.navigate(Page::Sites);
                self.blur();
            }
            Id::NavLock => {
                self.navigate(Page::Lock);
                self.blur();
            }
            Id::NavSettings => {
                self.navigate(Page::Settings);
                self.blur();
            }
            Id::AddSite => {
                self.navigate(Page::Add);
                self.domain.clear();
                self.focus_input(Id::DomainInput, super::ui::CONTENT_X);
            }
            Id::Back => {
                self.navigate(Page::Sites);
                self.blur();
            }
            Id::DomainInput | Id::Password | Id::Cooldown | Id::DateField | Id::TextPath => {
                if !Self::readonly(id) {
                    self.focus_input(id, x);
                }
            }
            Id::AddButton => {
                self.add_domain();
                self.blur();
            }
            Id::List => {}
            Id::RemoveButton => self.remove_domain(),
            Id::LockButton => self.lock_now(),
            Id::UnlockButton => self.unlock_request(),
            Id::CancelButton => self.unlock_cancel(),
            Id::Browse => self.choose_text(),
            Id::OpenText => self.open_text(),
            Id::SaveText => self.save_text(),
            Id::Toggle => self.toggle_open_on_block(),
            Id::Min => unsafe {
                SendMessageW(
                    self.hwnd,
                    WM_SYSCOMMAND,
                    Some(WPARAM(SC_MINIMIZE as usize)),
                    Some(LPARAM(0)),
                );
            },
            Id::Max => unsafe {
                let command = if IsZoomed(self.hwnd).as_bool() {
                    SC_RESTORE
                } else {
                    SC_MAXIMIZE
                };
                SendMessageW(
                    self.hwnd,
                    WM_SYSCOMMAND,
                    Some(WPARAM(command as usize)),
                    Some(LPARAM(0)),
                );
            },
            Id::Close => unsafe {
                SendMessageW(self.hwnd, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));
            },
        }
    }

    fn handle_click(&mut self, lparam: LPARAM) {
        let (x, y) = self.point(lparam);
        let Some(id) = self.hit(x, y) else {
            self.blur();
            return;
        };
        if id == Id::List {
            let Some(rect) = self.layout().get(Id::List) else {
                return;
            };
            let row = self.scroll + ((y - rect.y) / ROW_H).floor().max(0.0) as usize;
            if row < self.domains.len() {
                self.selection = Some(row);
                self.invalidate();
            }
            return;
        }
        if id == Id::DomainInput
            || id == Id::Password
            || id == Id::Cooldown
            || id == Id::DateField
            || id == Id::TextPath
        {
            if !Self::readonly(id) {
                self.focus_input(id, x);
            }
            return;
        }
        self.blur();
        self.activate(id, x);
    }

    fn handle_char(&mut self, ch: char) {
        let Some(id) = self.focused else {
            return;
        };
        if Self::readonly(id) {
            return;
        }
        if ch == '\r' || ch == '\n' {
            return;
        }
        if ch == '\u{8}' {
            if let Some(edit) = self.input_mut(id) {
                edit.backspace();
            }
            self.caret_on = true;
            self.invalidate();
            return;
        }
        if (ch as u32) < 0x20 {
            return;
        }
        if let Some(edit) = self.input_mut(id) {
            edit.insert(ch);
        }
        self.caret_on = true;
        self.invalidate();
    }

    fn handle_key(&mut self, vk: VIRTUAL_KEY) {
        if vk == VK_TAB {
            let ids = self.inputs_visible();
            if ids.is_empty() {
                return;
            }
            let next = match self.focused.and_then(|id| ids.iter().position(|item| *item == id)) {
                Some(index) => ids[(index + 1) % ids.len()],
                None => ids[0],
            };
            let x = self
                .layout()
                .get(next)
                .map(|rect| rect.x + 12.0)
                .unwrap_or(0.0);
            self.focus_input(next, x);
            return;
        }
        if vk == VK_ESCAPE {
            self.navigate(Page::Sites);
            self.blur();
            return;
        }
        if vk == VK_RETURN {
            if self.adding() {
                self.add_domain();
            }
            return;
        }
        let Some(id) = self.focused else {
            return;
        };
        if Self::readonly(id) {
            return;
        }
        let ctrl = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) } < 0;
        if ctrl && vk == VIRTUAL_KEY(0x56) {
            if let Some(text) = clipboard_text() {
                if let Some(edit) = self.input_mut(id) {
                    edit.paste(&text);
                }
                self.invalidate();
            }
            return;
        }
        let Some(edit) = self.input_mut(id) else {
            return;
        };
        match vk {
            VK_LEFT => edit.left(),
            VK_RIGHT => edit.right(),
            VK_HOME => edit.home(),
            VK_END => edit.end(),
            VK_DELETE => edit.delete(),
            VK_BACK => edit.backspace(),
            _ => return,
        }
        self.caret_on = true;
        self.invalidate();
    }

    fn submit(&mut self, job: Work) -> bool {
        if self.work.try_send(job).is_ok() {
            return true;
        }
        self.show_error("CoreBlock", "Worker busy. Retry shortly.");
        false
    }

    fn add_domain(&mut self) {
        let input = self.domain.text.trim().to_string();
        if input.is_empty() {
            self.show_error("Add domain", "Enter a domain, such as example.com.");
            return;
        }
        if self.submit(Work::Request(Request::Add { domain: input })) {
            self.focused = None;
        }
    }

    fn remove_domain(&mut self) {
        if self.view.locked {
            self.navigate(Page::Lock);
            return;
        }
        let Some(index) = self.selection else {
            self.show_error("Remove domain", "Select a domain first.");
            return;
        };
        let Some(domain) = self.domains.get(index).cloned() else {
            self.show_error("Remove domain", "Could not read the selected domain.");
            return;
        };
        self.submit(Work::Request(Request::Remove {
            domain,
            password: None,
        }));
    }

    fn lock_now(&mut self) {
        let password = self.password.text.clone();
        if password.chars().count() < 12 {
            self.show_error("Lock", "Use at least 12 characters.");
            return;
        }
        let cooldown = match self.cooldown.text.trim() {
            "" => 25,
            value => match value.parse::<u32>() {
                Ok(value) if value <= 1440 => value,
                _ => {
                    self.show_error(
                        "Lock",
                        "The waiting period must be between 0 and 1440 minutes.",
                    );
                    return;
                }
            },
        };
        let until = match parse_lock_until(&self.lock_date.text) {
            Ok(value) => value,
            Err(err) => {
                self.show_error("Lock", &err);
                return;
            }
        };
        let recovery = coreblock_core::crypto::generate_recovery_code();
        self.show_info(
            "Save your recovery code",
            &format!("Record this single-use code before the lock is applied:\n\n{recovery}"),
        );
        self.submit(Work::Request(Request::Lock {
            until,
            password,
            cooldown_minutes: cooldown,
            recovery_code: Some(recovery),
        }));
    }

    fn unlock_request(&mut self) {
        let password = self.password.text.clone();
        if password.is_empty() {
            self.show_error("Unlock", "Enter your password or recovery code.");
            return;
        }
        self.submit(Work::Request(Request::UnlockRequest { password }));
    }

    fn unlock_cancel(&mut self) {
        self.submit(Work::Request(Request::UnlockCancel));
    }

    fn toggle_open_on_block(&mut self) {
        let next = !self.view.open_on_block;
        self.submit(Work::Request(Request::SetOpenOnBlock { enabled: next }));
    }

    fn choose_text(&mut self) {
        let mut buffer = [0u16; 1024];
        let filter = wide("Text files (*.txt)\0*.txt\0All files (*.*)\0*.*\0\0");
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.hwnd,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: windows::core::PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
            ..Default::default()
        };
        unsafe {
            if GetOpenFileNameW(&mut dialog).as_bool() {
                let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(0);
                let path = String::from_utf16_lossy(&buffer[..len]);
                self.draft_path = Some(path.clone());
                if let Some(edit) = self.input_mut(Id::TextPath) {
                    *edit = Edit::with_text(&path);
                }
                self.show_info(
                    "Block text",
                    "File selected. Choose Save text settings to apply it.",
                );
                self.invalidate();
            }
        }
    }

    fn save_text(&mut self) {
        let path = self.text_path.text.clone();
        if path.trim().is_empty() {
            self.show_error("Block text", "Choose a text file first.");
            return;
        }
        self.submit(Work::Request(Request::SetText {
            path: Some(path),
            open_on_block: self.view.open_on_block,
        }));
    }

    fn open_text(&mut self) {
        self.submit(Work::Open(self.text_path.text.clone()));
    }

    fn disable_service(&mut self) {
        if self.submit(Work::Disable) {
            self.hide_to_tray();
        }
    }

    fn show_error(&self, title: &str, message: &str) {
        let message = wide(message);
        let title = wide(title);
        unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(message.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    fn show_info(&self, title: &str, message: &str) {
        let message = wide(message);
        let title = wide(title);
        unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(message.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    fn hide_to_tray(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
        }
        self.blur();
        if !self.tray_hint_shown {
            self.tray_hint_shown = true;
            self.tray_balloon(
                "CoreBlock is running in the background. Click the icon to reopen it.",
                "CoreBlock",
                false,
            );
        }
    }

    fn show_window(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.invalidate();
    }

    fn exit_app(&mut self) {
        self.remove_tray();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn apply_error(&mut self, err: &str) {
        if !self.view.online && self.view.detail == err {
            return;
        }
        self.view = View {
            chip: "Service disconnected".into(),
            detail: err.into(),
            ..Default::default()
        };
        self.selection = None;
        self.clamp_scroll();
        self.invalidate();
    }

    fn apply_status(&mut self, status: StatusData) {
        let first =
            self.first_status || self.last_instance != status.started_at;
        self.first_status = false;
        self.last_instance = status.started_at;
        let previous_seq = self.last_seq;
        self.last_seq = status.block_seq;
        let new_block = !first && status.block_seq > previous_seq;
        let blocked_domain = if new_block {
            status
                .notification_domain
                .clone()
                .or_else(|| status.last_block_domain.clone())
        } else {
            None
        };

        let domains_changed = self.domains != status.domains;
        let view = View {
            online: true,
            chip_ok: status.service_ok && status.policy_applied,
            chip: if !status.service_ok {
                "Proxy unavailable"
            } else if status.policy_applied {
                "Protection active"
            } else {
                "Policy pending"
            }
            .into(),
            locked: status.locked,
            open_on_block: status.open_on_block,
            pending: status
                .pending_remaining
                .map(|r| format!("Unlock in {}", format_duration(r))),
            detail: status.warning.clone().unwrap_or_else(|| {
                format!(
                    "{} · {}",
                    version_text(&status.version),
                    upstream_text(status.upstream_active.as_deref())
                )
            }),
        };
        let changed = self.view != view;
        self.view = view;

        if domains_changed {
            let selected = self
                .selection
                .and_then(|index| self.domains.get(index).cloned());
            self.domains = status.domains.clone();
            self.selection = selected
                .and_then(|host| self.domains.iter().position(|domain| domain == &host));
            self.clamp_scroll();
        }

        let text_path = status.text_path.clone().unwrap_or_default();
        if self.draft_path.is_none() && self.text_path.text != text_path {
            self.text_path = Edit::with_text(&text_path);
        }

        if let Some(domain) = blocked_domain.as_deref() {
            self.tray_balloon(
                &format!("{domain} blocked"),
                "CoreBlock",
                true,
            );
            if status.open_on_block && status.text_exists {
                self.open_notepad(status.text_path.as_deref());
            }
        }

        if changed || domains_changed {
            self.invalidate();
        }
    }

    fn open_notepad(&mut self, path: Option<&str>) {
        let Some(path) = path else {
            return;
        };
        let now = unix_now();
        if now - self.last_notepad < 15 {
            return;
        }
        self.last_notepad = now;
        self.submit(Work::Open(path.into()));
    }

    fn drain_results(&mut self) {
        loop {
            let event = self.status_rx.try_recv();
            let Ok(event) = event else {
                break;
            };
            match event {
                UiResult::Status(Ok(status)) => self.apply_status(status),
                UiResult::Status(Err(err)) => self.apply_error(&err),
                UiResult::Completed(request, Ok(reply)) if reply.ok => match request {
                    Request::Add { domain } if self.domain.text == domain => {
                        self.domain.clear();
                        if self.page == Page::Add {
                            self.navigate(Page::Sites);
                        }
                        self.invalidate();
                    }
                    Request::Remove { .. }
                        if reply.data.get("removed").and_then(|v| v.as_bool()) == Some(false) =>
                    {
                        self.show_info(
                            "Removal pending",
                            "Unlock requested. Remove the domain after the waiting period.",
                        )
                    }
                    Request::SetText { path, .. } => {
                        if self.draft_path.as_ref() == path.as_ref() {
                            self.draft_path = None;
                        }
                    }
                    Request::Lock { password, .. } | Request::UnlockRequest { password } => {
                        if self.password.text == password {
                            self.password.clear();
                        }
                        if let Ok(result) = serde_json::from_value::<UnlockResult>(reply.data) {
                            self.show_info("Unlock requested", &format!("Unlock time: {}. A used recovery code stays consumed if you cancel.", format_ts(result.unlock_at)));
                        }
                    }
                    _ => {}
                },
                UiResult::Completed(_, Ok(reply)) => self.show_error(
                    "CoreBlock",
                    reply.error.as_deref().unwrap_or("Request failed"),
                ),
                UiResult::Completed(_, Err(err)) | UiResult::FileError(err) => {
                    self.show_error("CoreBlock", &err)
                }
                UiResult::Disabled(Ok(())) => {
                    self.exit_app();
                    return;
                }
                UiResult::Disabled(Err(err)) => {
                    self.show_window();
                    self.show_error("Disable service", &err);
                }
            }
        }
    }

    fn start_worker(&mut self) {
        let hwnd = self.hwnd.0 as isize;
        let tx = self.status_tx.clone();
        let Some(jobs) = self.jobs.take() else {
            return;
        };
        let spawned = thread::Builder::new()
            .name("cb-ui-worker".into())
            .spawn(move || loop {
                if tx.send(UiResult::Status(client::status())).is_err() {
                    break;
                }
                post_status(hwnd);
                match jobs.recv_timeout(Duration::from_secs(1)) {
                    Ok(Work::Request(request)) => {
                        let result = client::request(&request);
                        if tx.send(UiResult::Completed(request, result)).is_err() {
                            break;
                        }
                        post_status(hwnd);
                    }
                    Ok(Work::Open(path)) => {
                        if let Err(err) = launch_text(&path) {
                            if tx.send(UiResult::FileError(err)).is_err() {
                                break;
                            }
                            post_status(hwnd);
                        }
                    }
                    Ok(Work::Disable) => {
                        let result = disable_and_stop();
                        if tx.send(UiResult::Disabled(result)).is_err() {
                            break;
                        }
                        post_status(hwnd);
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            });
        if spawned.is_err() {
            self.show_error("CoreBlock", "Cannot start service worker.");
        }
    }

    fn add_tray(&mut self) {
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ID;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = CMD_TRAY;
        data.hIcon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
        set_wide(&mut data.szTip, "CoreBlock");
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                self.tray_added = true;
            }
        }
    }

    fn remove_tray(&mut self) {
        if !self.tray_added {
            return;
        }
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ID;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
        self.tray_added = false;
    }

    fn tray_balloon(&mut self, message: &str, title: &str, warning: bool) {
        if !self.tray_added {
            return;
        }
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ID;
        data.uFlags = NIF_INFO;
        data.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 0 };
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        set_wide(&mut data.szInfo, message);
        set_wide(&mut data.szInfoTitle, title);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn tray_menu(&mut self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, 1, w!("Show"));
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("Disable service"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                3,
                w!("Close window (keep service running)"),
            );
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(self.hwnd);
            let command =
                TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    None,
                    self.hwnd,
                    None,
                )
                .0 as u32;
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match command {
                1 => self.show_window(),
                2 => self.disable_service(),
                3 => self.exit_app(),
                _ => {}
            }
        }
    }

    fn is_over_input(&self, x: f32, y: f32) -> bool {
        matches!(
            self.hit(x, y),
            Some(Id::DomainInput | Id::Password | Id::Cooldown | Id::DateField | Id::TextPath)
        )
    }

    fn hit_test(&self, screen_x: i32, screen_y: i32) -> u32 {
        let mut point = POINT {
            x: screen_x,
            y: screen_y,
        };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut point);
        }
        let zoomed = unsafe { IsZoomed(self.hwnd) }.as_bool();
        let scale = self.scale();
        let width = self.client_px.0 as f32;
        let height = self.client_px.1 as f32;
        let border = 7.0 * scale;
        let (x, y) = (point.x as f32, point.y as f32);
        // The caption buttons own the top-right corner, including the last few
        // pixels, so closing the window never turns into a resize edge.
        if y < TITLEBAR * scale && x >= width - 138.0 * scale {
            return HTCLIENT;
        }
        if !zoomed {
            let left = x < border;
            let right = x >= width - border;
            let top = y < border;
            let bottom = y >= height - border;
            let code = match (left, right, top, bottom) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, _, _, _) => HTLEFT,
                (_, true, _, _) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (_, _, _, true) => HTBOTTOM,
                _ => 0,
            };
            if code != 0 {
                return code;
            }
        }
        if y < TITLEBAR * scale {
            return HTCAPTION;
        }
        HTCLIENT
    }

    fn handle(&mut self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_NCCALCSIZE => {
                if wparam.0 == 0 {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                if unsafe { IsZoomed(hwnd) }.as_bool() {
                    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                    let mut info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if unsafe {
                        windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info)
                    }
                    .as_bool()
                    {
                        let params = lparam.0 as *mut NCCALCSIZE_PARAMS;
                        unsafe {
                            (*params).rgrc[0] = info.rcWork;
                        }
                    }
                }
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let x = low_word(lparam.0);
                let y = high_word(lparam.0);
                let code = self.hit_test(x, y);
                if code != HTCLIENT {
                    return LRESULT(code as isize);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_GETMINMAXINFO => {
                let info = lparam.0 as *mut MINMAXINFO;
                let scale = self.scale();
                unsafe {
                    (*info).ptMinTrackSize.x = (880.0 * scale) as i32;
                    (*info).ptMinTrackSize.y = (560.0 * scale) as i32;
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as f32;
                self.dpi = dpi.max(96.0);
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.set_dpi(self.dpi);
                }
                let suggested = lparam.0 as *const RECT;
                let rect = unsafe { *suggested };
                let scale = self.scale();
                let width = (LOGICAL_W as f32 * scale).round() as i32;
                let height = (LOGICAL_H as f32 * scale).round() as i32;
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.invalidate();
                LRESULT(0)
            }
            WM_SIZE => {
                let mut client = RECT::default();
                unsafe {
                    let _ = GetClientRect(hwnd, &mut client);
                }
                self.client_px = ((client.right - client.left).max(1), (client.bottom - client.top).max(1));
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.ensure_target(
                        hwnd,
                        self.client_px.0 as u32,
                        self.client_px.1 as u32,
                    );
                }
                self.clamp_scroll();
                self.invalidate();
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                unsafe {
                    BeginPaint(hwnd, &mut paint);
                }
                self.paint();
                unsafe {
                    let _ = EndPaint(hwnd, &paint);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                let (x, y) = self.point(lparam);
                let hover = self.hit(x, y);
                if hover != self.hover {
                    self.hover = hover;
                    self.invalidate();
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_EVENT => {
                if self.hover.take().is_some() {
                    self.invalidate();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = self.point(lparam);
                self.pressed = self.hit(x, y);
                unsafe {
                    SetCapture(hwnd);
                }
                if let Some(id) = self.pressed {
                    if id == Id::List {
                        self.handle_click(lparam);
                        self.pressed = None;
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                let pressed = self.pressed.take();
                if let Some(pressed) = pressed {
                    let (x, y) = self.point(lparam);
                    if self.hit(x, y) == Some(pressed) {
                        self.handle_click(lparam);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if self.list_visible() {
                    let delta = high_word(wparam.0 as isize);
                    let rows = self.visible_rows();
                    let max = self.domains.len().saturating_sub(rows);
                    if delta < 0 {
                        self.scroll = (self.scroll + 3).min(max);
                    } else {
                        self.scroll = self.scroll.saturating_sub(3);
                    }
                    self.invalidate();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                self.handle_key(VIRTUAL_KEY(wparam.0 as u16));
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    self.handle_char(ch);
                }
                LRESULT(0)
            }
            WM_SETFOCUS => {
                if self.focused.is_some() {
                    unsafe {
                        SetTimer(Some(hwnd), TIMER_CARET, 530, None);
                    }
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                self.caret_on = false;
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_CARET);
                }
                self.invalidate();
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_CARET => {
                if self.focused.is_some() {
                    self.caret_on = !self.caret_on;
                    self.invalidate();
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hit = (lparam.0 & 0xFFFF) as u32;
                if hit == HTCLIENT {
                    let mut point = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut point);
                    }
                    let mut local = point;
                    unsafe {
                        let _ = ScreenToClient(hwnd, &mut local);
                    }
                    let scale = self.scale();
                    let over_input =
                        self.is_over_input(local.x as f32 / scale, local.y as f32 / scale);
                    let cursor = if over_input {
                        unsafe { LoadCursorW(None, IDC_IBEAM) }.unwrap_or_default()
                    } else {
                        unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default()
                    };
                    unsafe {
                        SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_CLOSE => {
                self.hide_to_tray();
                LRESULT(0)
            }
            WM_DESTROY => {
                self.remove_tray();
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                }
                LRESULT(0)
            }
            CMD_STATUS => {
                self.drain_results();
                LRESULT(0)
            }
            CMD_TRAY => {
                match lparam.0 as u32 {
                    0x0202 | 0x0400 => self.show_window(),
                    0x0205 => self.tray_menu(),
                    _ => {}
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if !pointer.is_null() {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(pointer));
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut App;
    if pointer.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = unsafe { &mut *pointer };
    app.handle(hwnd, msg, wparam, lparam)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_wide(buffer: &mut [u16], text: &str) {
    let encoded: Vec<u16> = text.encode_utf16().collect();
    let len = encoded.len().min(buffer.len().saturating_sub(1));
    buffer[..len].copy_from_slice(&encoded[..len]);
    buffer[len] = 0;
}

fn clipboard_text() -> Option<String> {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let handle = GetClipboardData(13).ok();
        let text = handle.and_then(|handle| {
            let pointer = windows::Win32::System::Memory::GlobalLock(
                windows::Win32::Foundation::HGLOBAL(handle.0),
            ) as *const u16;
            if pointer.is_null() {
                return None;
            }
            let mut length = 0usize;
            while *pointer.add(length) != 0 {
                length += 1;
            }
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length));
            let _ = windows::Win32::System::Memory::GlobalUnlock(
                windows::Win32::Foundation::HGLOBAL(handle.0),
            );
            Some(value)
        });
        let _ = CloseClipboard();
        text
    }
}

fn post_status(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), CMD_STATUS, WPARAM(0), LPARAM(0));
    }
}

fn launch_text(path: &str) -> Result<(), String> {
    if !std::path::Path::new(path).is_file() {
        return Err("Text file not found".into());
    }
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn disable_and_stop() -> Result<(), String> {
    match client::request(&Request::RestorePolicies) {
        Ok(reply) if !reply.ok => {
            return Err(reply
                .error
                .unwrap_or_else(|| "Browser policies could not be restored".into()))
        }
        _ => {}
    }
    crate::service::stop_installed()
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
        Some(value) => match value
            .strip_prefix("socks5:")
            .or_else(|| value.strip_prefix("shroudly:"))
        {
            Some(addr) => format!("SOCKS5 · {addr}"),
            None if value == "direct" => "Direct connection".to_string(),
            None => value.to_string(),
        },
        None => "Unknown".to_string(),
    }
}

fn parse_lock_until(input: &str) -> Result<Option<i64>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime,
    };
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let mut parts = text.split('-');
    let year = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1970..=2100).contains(value))
        .ok_or_else(|| "Year must be between 1970 and 2100.".to_string())?;
    let month = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1..=12).contains(value))
        .ok_or_else(|| "Month must be between 01 and 12.".to_string())?;
    let day = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1..=days_in_month(year, month)).contains(value))
        .ok_or_else(|| "Invalid day for this month.".to_string())?;
    if parts.next().is_some() {
        return Err("Use YYYY-MM-DD, for example 2026-12-31.".to_string());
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
        return Err("Cannot convert local date.".to_string());
    }
    let mut file_time: FILETIME = unsafe { std::mem::zeroed() };
    if unsafe { SystemTimeToFileTime(&utc, &mut file_time) } == 0 {
        return Err("Cannot convert date.".to_string());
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
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime,
    };
    if ts <= 0 {
        return "-".to_string();
    }
    let Some(ticks) = (ts as u64 + 11_644_473_600).checked_mul(10_000_000) else {
        return "-".to_string();
    };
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
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let (status_tx, status_rx) = channel();
    let (work_tx, work_rx) = sync_channel(16);
    let mut app = Box::new(App::new(status_rx, status_tx, work_tx, work_rx));
    let pointer = app.as_mut() as *mut App as isize;

    let class_name = w!("CoreBlockUI");
    let instance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(instance.0),
        hIcon: unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
    }

    let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU;
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("CoreBlock"),
            style,
            0,
            0,
            LOGICAL_W,
            LOGICAL_H,
            None,
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        unsafe {
            drop(Box::from_raw(pointer as *mut App));
        }
        unsafe {
            MessageBoxW(
                None,
                w!("Cannot create the CoreBlock window."),
                w!("CoreBlock"),
                MB_OK | MB_ICONERROR,
            );
        }
        return;
    };

    app.hwnd = hwnd;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, pointer);
        // The window was created before its WndProc could own it, so ask DWM
        // to recalculate the frame now that WM_NCCALCSIZE removes it.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) } as f32;
    app.dpi = dpi.max(96.0);
    app.client_px = (
        (LOGICAL_W as f32 * app.scale()).round() as i32,
        (LOGICAL_H as f32 * app.scale()).round() as i32,
    );

    // Dark, borderless shell: DWM keeps the shadow, rounded corners and native
    // animations while the caption and frame are drawn by us.
    unsafe {
        let dark = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let border: u32 = 0x0028_2422;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }

    // Center the window on the work area unless the launcher asked for a spot.
    let mut x = 0;
    let mut y = 0;
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        x = (info.rcWork.left + info.rcWork.right) / 2 - app.client_px.0 / 2;
        y = (info.rcWork.top + info.rcWork.bottom) / 2 - app.client_px.1 / 2;
    }
    use windows::Win32::System::Threading::{GetStartupInfoW, STARTF_USEPOSITION, STARTUPINFOW};
    let mut startup = STARTUPINFOW::default();
    unsafe {
        GetStartupInfoW(&mut startup);
    }
    if (startup.dwFlags.0 & STARTF_USEPOSITION.0) != 0 {
        x = startup.dwX as i32;
        y = startup.dwY as i32;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            app.client_px.0,
            app.client_px.1,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
    app.add_tray();
    app.start_worker();
    app.invalidate();
    // The window owns the state from here: WM_NCDESTROY drops it.
    std::mem::forget(app);

    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if !result.as_bool() {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_dates_from_ui_and_legacy_status() {
        assert!(parse_lock_until("2101-01-01").is_err());
        assert!(parse_lock_until("2028-02-29").unwrap().is_some());
        assert!(parse_lock_until("2027-02-29").is_err());
        assert_eq!(format_ts(i64::MAX), "-");
    }

    #[test]
    fn embedded_inter_fonts_build_a_private_collection() {
        let renderer = Renderer::new(96.0).expect("Direct2D factory");
        assert!(
            renderer.has_embedded_fonts(),
            "in-memory Inter collection should be available"
        );
    }

    #[test]
    fn caret_editing_counts_characters() {
        let mut edit = Edit::with_text("abc");
        edit.left();
        edit.backspace();
        assert_eq!(edit.text, "ac");
        assert_eq!(edit.caret, 1);
        edit.insert('ş');
        assert_eq!(edit.text, "aşc");
        assert_eq!(edit.caret, 2);
    }
}
