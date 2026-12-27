use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut, without_provenance};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use relay_windows::wide;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_SETLIMITTEXT, WM_MOUSELEAVE};
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::canvas::{ButtonRole, Canvas, FontRole, Icon, Rect, WidgetState, theme};

const TRAY: u32 = WM_APP + 10;

const MENU_CMD: u32 = WM_APP + 11;

const READD: u32 = WM_APP + 12;

const MENU_SHOW: usize = 101;

const MENU_INVITE: usize = 102;

const MENU_LOG: usize = 103;

const MENU_EXIT: usize = 104;

const EDIT_NAME_ID: usize = 201;

const EDIT_TARGET_ID: usize = 202;

const EDIT_PORT_ID: usize = 203;

const EM_SETSEL_MSG: u32 = 0x00B1;

const DWMWA_DARK_MODE: u32 = 20;

const DWMWA_CORNER_PREFERENCE: u32 = 33;

const DWMWA_BORDER_COLOR_ATTR: u32 = 34;

const DWMWCP_ROUND_VAL: u32 = 2;

static TASKBAR: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]

pub enum Tab {
    #[default]
    Live,
    Mcp,
    Access,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]

pub enum Status {
    #[default]
    Idle,
    Active,
    Pairing,
}

impl Status {
    const fn index(self) -> usize {

        match self {
            Self::Idle => 0,
            Self::Active => 1,
            Self::Pairing => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]

pub enum CopyKind {
    Address,
    Fingerprint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]

pub enum InputField {
    McpName,
    McpTarget,
    Port,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]

pub enum Hit {
    OpenLog,
    Hide,
    SwitchTab(Tab),
    Copy(CopyKind),
    StopSession(usize),
    TestMcp(usize),
    EditMcp(usize),
    NewMcp,
    ToggleScopeMenu,
    PickScope(&'static str),
    CloseScopeMenu,
    PickTransport(&'static str),
    DeleteMcp(usize),
    CancelMcp,
    SaveMcp,
    ToggleInvite,
    RevokePeer(usize),
    SavePort,
    ToggleDiscovery,
    ToggleAutostart,
    FocusInput(InputField),
}

pub enum Event {
    Tick,
    MenuShow,
    MenuInvite,
    MenuLog,
    MenuExit,
    Escape,
    Hit(Hit),
    EditChanged,
    Quit,
}

pub struct SessionCard {
    pub batch:   String,
    pub state:   String,
    pub workdir: String,
    pub peer:    String,
}

pub enum ProbeStatus {
    Idle,
    Testing,
    Ok(usize),
    Err(String),
}

pub struct McpCard {
    pub name:      String,
    pub transport: String,
    pub scope:     String,
    pub summary:   String,
    pub probe:     ProbeStatus,
}

pub struct DraftCard<'a> {
    pub is_new:     bool,
    pub index:      Option<usize>,
    pub scope:      &'a str,
    pub transport:  &'a str,
    pub scope_open: bool,
    pub error:      Option<&'a str>,
}

pub struct ViewModel<'a> {
    pub version:     &'a str,
    pub tab:         Tab,
    pub status:      Status,
    pub address:     &'a str,
    pub fingerprint: &'a str,
    pub copied:      Option<CopyKind>,
    pub sessions:    &'a [SessionCard],
    pub peers:       &'a [String],
    pub invitation:  Option<(&'a str, u64, u8)>,
    pub mcps:        &'a [McpCard],
    pub draft:       Option<DraftCard<'a>>,
    pub saved_port:  u16,
    pub discovery:   bool,
    pub autostart:   bool,
}

pub fn report_error(message: &str) {

    unsafe {

        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("DevRelay Node").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub struct EditBox {
    hwnd: HWND,
}

impl EditBox {
    fn create(parent: HWND, id: usize, font: HFONT, extra_style: u32) -> Result<Self> {

        unsafe {

            let hwnd = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32 | extra_style,
                0,
                0,
                0,
                0,
                parent,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            );

            ensure!(!hwnd.is_null(), io::Error::last_os_error());

            SendMessageW(hwnd, WM_SETFONT, font as usize, 1);

            SendMessageW(hwnd, EM_SETLIMITTEXT, 4096, 0);

            Ok(Self { hwnd })
        }
    }

    pub fn set_text(&self, value: &str) {

        if self.value() == value {

            return;
        }

        unsafe {

            SetWindowTextW(self.hwnd, wide(value).as_ptr());
        }
    }

    pub fn value(&self) -> String {

        unsafe {

            let len = GetWindowTextLengthW(self.hwnd);

            let mut buf = vec![0u16; len as usize + 1];

            let n = GetWindowTextW(self.hwnd, buf.as_mut_ptr(), len + 1);

            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    fn focused(&self) -> bool {

        unsafe {

            GetFocus() == self.hwnd
        }
    }

    fn focus(&self) {

        unsafe {

            ShowWindow(self.hwnd, SW_SHOW);

            SetFocus(self.hwnd);

            let len = GetWindowTextLengthW(self.hwnd) as usize;

            SendMessageW(self.hwnd, EM_SETSEL_MSG, len, len as isize);
        }
    }

    fn place_focused(&self, box_rect: Rect, clip_rect: Rect, pad_x: i32, text_h: i32) {

        let pad_y = ((box_rect.h - text_h) / 2).max(2);

        let inner = box_rect.inset(pad_x, pad_y);

        let top = inner.y.max(clip_rect.y);

        let bot = inner.bottom().min(clip_rect.bottom());

        let visible = self.focused() && bot - top >= 10;

        unsafe {

            if visible {

                MoveWindow(self.hwnd, inner.x, top, inner.w, bot - top, 1);

                if IsWindowVisible(self.hwnd) == 0 {

                    ShowWindow(self.hwnd, SW_SHOW);
                }
            } else if IsWindowVisible(self.hwnd) != 0 {

                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn hide(&self) {

        unsafe {

            if IsWindowVisible(self.hwnd) != 0 {

                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

struct Icons {
    big:   [HICON; 3],
    small: [HICON; 3],
}

struct SharedState {
    canvas:         Canvas,
    input_brush:    HBRUSH,
    hand_cursor:    HCURSOR,
    arrow_cursor:   HCURSOR,
    header_h:       i32,
    body_rect:      Rect,
    scroll_y:       i32,
    max_scroll:     i32,
    pin_bottom:     bool,
    hits:           Vec<(Rect, Hit)>,
    hovered:        Option<usize>,
    pressed:        Option<usize>,
    tracking:       bool,
    in_modal:       bool,
    deactivated_at: Option<Instant>,
    queue:          VecDeque<Event>,
}

impl Drop for SharedState {
    fn drop(&mut self) {

        unsafe {

            if !self.input_brush.is_null() {

                DeleteObject(self.input_brush);
            }
        }
    }
}

impl SharedState {
    fn hit_index(&self, x: i32, y: i32) -> Option<usize> {

        self.hits.iter().position(|(r, _)| r.contains(x, y))
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {

    unsafe {

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SharedState>;

        match message {
            id if id != 0 && id == TASKBAR.load(Ordering::Relaxed) => {

                PostMessageW(hwnd, READD, 0, 0);

                0
            },
            WM_CLOSE => {

                ShowWindow(hwnd, SW_HIDE);

                0
            },
            WM_NCHITTEST => HTCLIENT as LRESULT,
            WM_ACTIVATE if !ptr.is_null() && (w & 0xFFFF) as u32 == WA_INACTIVE => {

                let target = l as HWND;

                let internal = !target.is_null() && (target == hwnd || IsChild(hwnd, target) != 0);

                let in_modal = (*ptr).borrow().in_modal;

                if !internal && !in_modal && IsWindowVisible(hwnd) != 0 {

                    {

                        let mut st = (*ptr).borrow_mut();

                        st.hovered = None;

                        st.pressed = None;

                        st.deactivated_at = Some(Instant::now());
                    }

                    ShowWindow(hwnd, SW_HIDE);
                }

                0
            },
            WM_ERASEBKGND => 1,
            WM_CTLCOLOREDIT if !ptr.is_null() => {

                let hdc = w as HDC;

                SetBkColor(hdc, theme::INPUT_BG.colorref());

                SetTextColor(hdc, theme::TEXT_MAIN.colorref());

                (*ptr).borrow().input_brush as LRESULT
            },
            WM_PAINT if !ptr.is_null() => {

                let mut ps = PAINTSTRUCT::default();

                let hdc = BeginPaint(hwnd, &mut ps);

                if !hdc.is_null() {

                    (*ptr).borrow().canvas.present(hdc);
                }

                EndPaint(hwnd, &ps);

                0
            },
            WM_SETCURSOR if !ptr.is_null() && (l & 0xFFFF) as u32 == HTCLIENT => {

                let st = (*ptr).borrow();

                SetCursor(
                    if st.hovered.is_some() {

                        st.hand_cursor
                    } else {

                        st.arrow_cursor
                    },
                );

                1
            },
            WM_MOUSEMOVE if !ptr.is_null() => {

                let x = (l & 0xFFFF) as i16 as i32;

                let y = ((l >> 16) & 0xFFFF) as i16 as i32;

                let mut st = (*ptr).borrow_mut();

                if !st.tracking {

                    let mut tme = TRACKMOUSEEVENT {
                        cbSize:      size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags:     TME_LEAVE,
                        hwndTrack:   hwnd,
                        dwHoverTime: 0,
                    };

                    if TrackMouseEvent(&mut tme) != 0 {

                        st.tracking = true;
                    }
                }

                let next = st.hit_index(x, y);

                if next != st.hovered {

                    st.hovered = next;

                    drop(st);

                    InvalidateRect(hwnd, null(), 0);

                    (*ptr).borrow_mut().queue.push_back(Event::EditChanged);
                }

                0
            },
            WM_MOUSELEAVE if !ptr.is_null() => {

                let mut st = (*ptr).borrow_mut();

                st.tracking = false;

                if st.hovered.take().is_some() {

                    drop(st);

                    InvalidateRect(hwnd, null(), 0);

                    (*ptr).borrow_mut().queue.push_back(Event::EditChanged);
                }

                0
            },
            WM_LBUTTONDOWN if !ptr.is_null() => {

                let x = (l & 0xFFFF) as i16 as i32;

                let y = ((l >> 16) & 0xFFFF) as i16 as i32;

                let hit = (*ptr).borrow().hit_index(x, y);

                if hit.is_none() {

                    SetFocus(hwnd);
                }

                {

                    let mut st = (*ptr).borrow_mut();

                    st.pressed = hit;

                    st.hovered = hit;

                    st.queue.push_back(Event::EditChanged);
                }

                SetCapture(hwnd);

                0
            },
            WM_LBUTTONUP if !ptr.is_null() => {

                let x = (l & 0xFFFF) as i16 as i32;

                let y = ((l >> 16) & 0xFFFF) as i16 as i32;

                ReleaseCapture();

                let mut st = (*ptr).borrow_mut();

                let pressed = st.pressed.take();

                let current = st.hit_index(x, y);

                st.hovered = current;

                if let Some(idx) = pressed
                    && current == Some(idx)
                    && let Some((_, act)) = st.hits.get(idx).copied()
                {

                    st.queue.push_back(Event::Hit(act));
                } else {

                    st.queue.push_back(Event::EditChanged);
                }

                0
            },
            WM_MOUSEWHEEL if !ptr.is_null() => {

                let delta = ((w >> 16) & 0xFFFF) as i16 as i32;

                let mut st = (*ptr).borrow_mut();

                if st.max_scroll > 0 {

                    let step = st.canvas.px(32.0);

                    let next = (st.scroll_y - delta * step / 120).clamp(0, st.max_scroll);

                    if next != st.scroll_y {

                        st.scroll_y = next;

                        st.queue.push_back(Event::EditChanged);
                    }
                }

                0
            },
            WM_COMMAND if !ptr.is_null() => {

                let id = w & 0xFFFF;

                let code = ((w >> 16) & 0xFFFF) as u32;

                if code == 0 && matches!(id, MENU_SHOW | MENU_INVITE | MENU_LOG | MENU_EXIT) {

                    PostMessageW(hwnd, MENU_CMD, id, 0);

                    return 0;
                }

                if matches!(id, EDIT_NAME_ID | EDIT_TARGET_ID | EDIT_PORT_ID)
                    && matches!(code, EN_CHANGE | EN_SETFOCUS | EN_KILLFOCUS)
                {

                    (*ptr).borrow_mut().queue.push_back(Event::EditChanged);
                }

                0
            },
            TRAY => {

                match l as u32 {
                    WM_LBUTTONUP if !ptr.is_null() => {

                        let recently_closed = (*ptr)
                            .borrow()
                            .deactivated_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));

                        if IsWindowVisible(hwnd) != 0 {

                            ShowWindow(hwnd, SW_HIDE);
                        } else if !recently_closed {

                            SetForegroundWindow(hwnd);

                            PostMessageW(hwnd, MENU_CMD, MENU_SHOW, 0);
                        }
                    },
                    WM_RBUTTONUP => {

                        let menu = CreatePopupMenu();

                        if menu.is_null() {

                            return 0;
                        }

                        if !ptr.is_null() {

                            (*ptr).borrow_mut().in_modal = true;
                        }

                        for (id, label) in [
                            (MENU_SHOW, "打开面板"),
                            (MENU_INVITE, "开始配对"),
                            (MENU_LOG, "查看日志"),
                            (MENU_EXIT, "退出执行端"),
                        ] {

                            AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
                        }

                        let mut pt = POINT::default();

                        GetCursorPos(&mut pt);

                        SetForegroundWindow(hwnd);

                        let cmd = TrackPopupMenu(
                            menu,
                            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            null(),
                        );

                        DestroyMenu(menu);

                        if !ptr.is_null() {

                            (*ptr).borrow_mut().in_modal = false;
                        }

                        if cmd != 0 {

                            PostMessageW(hwnd, MENU_CMD, cmd as usize, 0);
                        } else if IsWindowVisible(hwnd) != 0 {

                            ShowWindow(hwnd, SW_HIDE);
                        }

                        PostMessageW(hwnd, WM_NULL, 0, 0);
                    },
                    _ => {},
                }

                0
            },
            WM_DESTROY => {

                PostQuitMessage(0);

                0
            },
            _ => DefWindowProcW(hwnd, message, w, l),
        }
    }
}

pub struct Form {
    hwnd:         HWND,
    width:        i32,
    height:       i32,
    scale:        f64,
    icons:        Icons,
    status:       Status,
    notified:     Cell<bool>,
    notification: NOTIFYICONDATAW,
    shared:       Rc<RefCell<SharedState>>,
    pub mcp_name: EditBox,
    pub mcp_cmd:  EditBox,
    pub port:     EditBox,
    clip_box:     EditBox,
}

impl Drop for Form {
    fn drop(&mut self) {

        unsafe {

            if self.notified.get() {

                Shell_NotifyIconW(NIM_DELETE, &self.notification);
            }

            KillTimer(self.hwnd, 1);

            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);

            DestroyWindow(self.hwnd);
        }
    }
}

impl Form {
    pub fn new(title: &str) -> Result<Self> {

        unsafe {

            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);

            let instance = GetModuleHandleW(null());

            let class_name = wide("DevRelayNode.Flyout");

            let dpi = GetDpiForSystem();

            let load_icon = |id, cx, cy| {

                let handle: HICON = LoadImageW(instance, without_provenance(id), IMAGE_ICON, cx, cy, LR_SHARED);

                if handle.is_null() {

                    LoadIconW(null_mut(), IDI_APPLICATION)
                } else {

                    handle
                }
            };

            let big_w = GetSystemMetricsForDpi(SM_CXICON, dpi);

            let big_h = GetSystemMetricsForDpi(SM_CYICON, dpi);

            let small_w = GetSystemMetricsForDpi(SM_CXSMICON, dpi);

            let small_h = GetSystemMetricsForDpi(SM_CYSMICON, dpi);

            let icons = Icons {
                big:   [1, 2, 3].map(|id| load_icon(id, big_w, big_h)),
                small: [1, 2, 3].map(|id| load_icon(id, small_w, small_h)),
            };

            let arrow_cursor = LoadCursorW(null_mut(), IDC_ARROW);

            let hand_cursor = LoadCursorW(null_mut(), IDC_HAND);

            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                lpfnWndProc: Some(window_proc),
                hCursor: arrow_cursor,
                hIcon: icons.big[0],
                hIconSm: icons.small[0],
                ..Default::default()
            };

            let _ = RegisterClassExW(&class);

            let scale = (dpi as f64 / 96.0)
                .min((GetSystemMetrics(SM_CYSCREEN) - 72) as f64 / 500.0)
                .min((GetSystemMetrics(SM_CXSCREEN) - 32) as f64 / 392.0)
                .max(0.75);

            let width = (392.0 * scale).round() as i32;

            let height = (500.0 * scale).round() as i32;

            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW,
                class_name.as_ptr(),
                wide(title).as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );

            ensure!(!hwnd.is_null(), io::Error::last_os_error());

            let dark_mode: i32 = 1;

            let corner_pref: u32 = DWMWCP_ROUND_VAL;

            let border_col: u32 = theme::WIN_BORDER.colorref();

            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_DARK_MODE,
                std::ptr::from_ref(&dark_mode).cast::<c_void>(),
                size_of::<i32>() as u32,
            );

            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CORNER_PREFERENCE,
                std::ptr::from_ref(&corner_pref).cast::<c_void>(),
                size_of::<u32>() as u32,
            );

            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR_ATTR,
                std::ptr::from_ref(&border_col).cast::<c_void>(),
                size_of::<u32>() as u32,
            );

            let canvas = Canvas::new(width, height, scale)?;

            let mono_font = canvas.fonts.get(FontRole::Mono);

            let header_h = canvas.px(54.0);

            let footer_h = canvas.px(48.0);

            let shared = Rc::new(RefCell::new(SharedState {
                canvas,
                input_brush: CreateSolidBrush(theme::INPUT_BG.colorref()),
                hand_cursor,
                arrow_cursor,
                header_h,
                body_rect: Rect::new(0, header_h, width, height - header_h - footer_h),
                scroll_y: 0,
                max_scroll: 0,
                pin_bottom: false,
                hits: Vec::with_capacity(32),
                hovered: None,
                pressed: None,
                tracking: false,
                in_modal: false,
                deactivated_at: None,
                queue: VecDeque::new(),
            }));

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&shared) as isize);

            let mcp_name = EditBox::create(hwnd, EDIT_NAME_ID, mono_font, 0)?;

            let mcp_cmd = EditBox::create(hwnd, EDIT_TARGET_ID, mono_font, 0)?;

            let port = EditBox::create(hwnd, EDIT_PORT_ID, mono_font, ES_NUMBER as u32 | ES_RIGHT as u32)?;

            let clip_box = EditBox::create(hwnd, 204, mono_font, 0)?;

            TASKBAR.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::Relaxed,
            );

            let mut notification = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uCallbackMessage: TRAY,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                hIcon: icons.small[0],
                ..Default::default()
            };

            let tip = wide("DevRelay · 笔记本执行端");

            notification.szTip[..tip.len()].copy_from_slice(&tip);

            let form = Self {
                hwnd,
                width,
                height,
                scale,
                icons,
                status: Status::Idle,
                notified: Cell::new(false),
                notification,
                shared,
                mcp_name,
                mcp_cmd,
                port,
                clip_box,
            };

            form.position_bottom_right();

            Ok(form)
        }
    }

    pub fn notify(&self) -> Result<()> {

        unsafe {

            ensure!(SetTimer(self.hwnd, 1, 1000, None) != 0, "无法创建托盘定时器");

            ensure!(
                Shell_NotifyIconW(NIM_ADD, &self.notification) != 0,
                "无法添加托盘图标。请在登录桌面启动或使用 --console"
            );
        }

        self.notified.set(true);

        Ok(())
    }

    pub fn set_status(&mut self, status: Status) {

        if self.status == status {

            return;
        }

        self.status = status;

        let index = status.index();

        let big = self.icons.big[index];

        let small = self.icons.small[index];

        self.notification.hIcon = small;

        unsafe {

            SendMessageW(self.hwnd, WM_SETICON, ICON_BIG as usize, big as isize);

            SendMessageW(self.hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);

            if self.notified.get() {

                Shell_NotifyIconW(NIM_MODIFY, &self.notification);
            }
        }
    }

    pub fn copy_to_clipboard(&self, value: &str) {

        unsafe {

            SetWindowTextW(self.clip_box.hwnd, wide(value).as_ptr());

            SendMessageW(self.clip_box.hwnd, EM_SETSEL_MSG, 0, -1);

            SendMessageW(self.clip_box.hwnd, WM_COPY, 0, 0);
        }
    }

    pub fn focus_input(&self, field: InputField) {

        match field {
            InputField::McpName => self.mcp_name.focus(),
            InputField::McpTarget => self.mcp_cmd.focus(),
            InputField::Port => self.port.focus(),
        }
    }

    pub fn reset_scroll(&self) {

        let mut st = self.shared.borrow_mut();

        st.scroll_y = 0;

        st.pin_bottom = false;
    }

    pub fn scroll_to_bottom(&self) {

        self.shared.borrow_mut().pin_bottom = true;
    }

    pub fn visible(&self) -> bool {

        unsafe {

            IsWindowVisible(self.hwnd) != 0
        }
    }

    pub(super) fn primary_work_area() -> RECT {

        unsafe {

            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);

            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };

            if !mon.is_null() && GetMonitorInfoW(mon, &mut info) != 0 {

                info.rcWork
            } else {

                RECT {
                    left:   0,
                    top:    0,
                    right:  GetSystemMetrics(SM_CXSCREEN),
                    bottom: GetSystemMetrics(SM_CYSCREEN) - 48,
                }
            }
        }
    }

    pub(super) fn position_bottom_right(&self) {

        unsafe {

            let margin = (10.0 * self.scale).round() as i32;

            let work = Self::primary_work_area();

            let x = (work.right - self.width - margin).max(work.left);

            let y = (work.bottom - self.height - margin).max(work.top);

            SetWindowPos(
                self.hwnd,
                HWND_TOP,
                x,
                y,
                self.width,
                self.height,
                SWP_NOACTIVATE | SWP_NOSIZE,
            );
        }
    }

    #[cfg(test)]

    pub(super) fn hwnd(&self) -> HWND {

        self.hwnd
    }

    #[cfg(test)]

    pub(super) fn margin(&self) -> i32 {

        (10.0 * self.scale).round() as i32
    }

    pub fn show(&self, open: bool) {

        unsafe {

            if open {

                self.shared.borrow_mut().deactivated_at = None;

                self.position_bottom_right();

                ShowWindow(self.hwnd, SW_SHOW);

                SetForegroundWindow(self.hwnd);

                SetFocus(self.hwnd);
            } else {

                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn confirm(&self, text: &str) -> bool {

        self.shared.borrow_mut().in_modal = true;

        let confirmed = unsafe {

            MessageBoxW(
                self.hwnd,
                wide(text).as_ptr(),
                wide("DevRelay Node").as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) == IDYES
        };

        self.shared.borrow_mut().in_modal = false;

        if self.visible() {

            unsafe {

                SetForegroundWindow(self.hwnd);
            }
        }

        confirmed
    }

    pub fn warn(&self, text: &str) {

        self.shared.borrow_mut().in_modal = true;

        unsafe {

            MessageBoxW(
                self.hwnd,
                wide(text).as_ptr(),
                wide("DevRelay Node").as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
        }

        self.shared.borrow_mut().in_modal = false;

        if self.visible() {

            unsafe {

                SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn render(&self, vm: &ViewModel<'_>) {

        let mut st = self.shared.borrow_mut();

        let prev_hits = std::mem::take(&mut st.hits);

        let resolve_state = |act: Hit, hovered: Option<usize>, pressed: Option<usize>| {

            if let Some(i) = pressed
                && prev_hits.get(i).is_some_and(|(_, h)| *h == act)
                && hovered == Some(i)
            {

                return WidgetState::Pressed;
            }

            if let Some(i) = hovered
                && prev_hits.get(i).is_some_and(|(_, h)| *h == act)
            {

                return WidgetState::Hover;
            }

            WidgetState::Normal
        };

        let hovered = st.hovered;

        let pressed = st.pressed;

        let w = st.canvas.width;

        let h = st.canvas.height;

        let header_h = st.header_h;

        let footer_h = st.canvas.px(48.0);

        let body = Rect::new(0, header_h, w, h - header_h - footer_h);

        st.body_rect = body;

        st.canvas.reset_clip();

        st.canvas.clear(theme::WIN_BG);

        // 1. Header Bar (Top-left brand icon ALWAYS dot-free!)
        st.canvas.fill_rect(Rect::new(0, 0, w, header_h), theme::HDR_BG);

        st.canvas.hline(0, w, header_h - 1, theme::DIVIDER);

        let pad_x = st.canvas.px(14.0);

        let brand_sz = st.canvas.px(26.0);

        st.canvas.draw_brand_icon(pad_x, (header_h - brand_sz) / 2, brand_sz);

        let title_x = pad_x + brand_sz + st.canvas.px(10.0);

        st.canvas.draw_text(
            "DevRelay Node",
            Rect::new(title_x, st.canvas.px(9.0), st.canvas.px(150.0), st.canvas.px(19.0)),
            FontRole::TitleBold,
            theme::TEXT_MAIN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let ver = format!("v{}", vm.version);

        st.canvas.draw_text(
            &ver,
            Rect::new(title_x, st.canvas.px(28.0), st.canvas.px(120.0), st.canvas.px(16.0)),
            FontRole::Mono,
            theme::TEXT_SUB,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let btn_h = st.canvas.px(28.0);

        let btn_y = (header_h - btn_h) / 2;

        let hide_rect = Rect::new(w - pad_x - btn_h, btn_y, btn_h, btn_h);

        let log_rect = Rect::new(hide_rect.x - st.canvas.px(6.0) - btn_h, btn_y, btn_h, btn_h);

        st.canvas.draw_button(
            hide_rect,
            ButtonRole::Secondary,
            resolve_state(Hit::Hide, hovered, pressed),
            Some(Icon::ChevronDown),
            "",
        );

        st.canvas.draw_button(
            log_rect,
            ButtonRole::Secondary,
            resolve_state(Hit::OpenLog, hovered, pressed),
            Some(Icon::FileText),
            "",
        );

        let (pill_label, pill_bg, pill_border, pill_fg, dot_col) = match vm.status {
            Status::Active => (
                "测试中",
                super::canvas::Rgba::rgb(0x102A42),
                super::canvas::Rgba::rgb(0x1E4E79),
                theme::TEXT_SKY,
                super::canvas::Rgba::rgb(0x38BDF8),
            ),
            Status::Pairing => (
                "配对中",
                super::canvas::Rgba::rgb(0x2D2212),
                super::canvas::Rgba::rgb(0x78521A),
                theme::TEXT_AMBER,
                super::canvas::Rgba::rgb(0xFBBF24),
            ),
            Status::Idle => (
                "待命",
                super::canvas::Rgba::rgb(0x0F2924),
                super::canvas::Rgba::rgb(0x195649),
                theme::TEXT_EMERALD,
                super::canvas::Rgba::rgb(0x10B981),
            ),
        };

        let (ptw, _) = st.canvas.measure_text(pill_label, FontRole::SansMedium);

        let pill_w = ptw + st.canvas.px(26.0);

        let pill_h = st.canvas.px(24.0);

        let pill_rect = Rect::new(
            log_rect.x - st.canvas.px(8.0) - pill_w,
            (header_h - pill_h) / 2,
            pill_w,
            pill_h,
        );

        st.canvas
            .rrect(pill_rect, pill_h as f32 * 0.5, Some(pill_bg), Some((1.0, pill_border)));

        let dot_r = 3.0 * self.scale as f32;

        let dot_cx = pill_rect.x as f32 + st.canvas.px(10.0) as f32;

        let dot_cy = pill_rect.y as f32 + pill_h as f32 * 0.5;

        st.canvas.circle(dot_cx, dot_cy, dot_r, dot_col);

        st.canvas.draw_text(
            pill_label,
            Rect::new(
                pill_rect.x + st.canvas.px(17.0),
                pill_rect.y,
                pill_w - st.canvas.px(22.0),
                pill_h,
            ),
            FontRole::SansMedium,
            pill_fg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let mut header_hits = vec![(log_rect, Hit::OpenLog), (hide_rect, Hit::Hide)];

        // 2. Scrollable Body Content
        st.canvas.set_clip(body);

        let content_x = pad_x;

        let content_w = w - pad_x * 2;

        let top_pad = st.canvas.px(12.0);

        let scroll_y = st.scroll_y;

        let mut cur_y = body.y + top_pad - scroll_y;

        let mut body_hits: Vec<(Rect, Hit)> = Vec::new();

        let mut scope_popup_anchor: Option<(Rect, String)> = None;

        let mut name_edit_rect: Option<Rect> = None;

        let mut cmd_edit_rect: Option<(Rect, &'static str)> = None;

        let mut port_edit_rect: Option<Rect> = None;

        let card_r = 12.0 * self.scale as f32;

        let gap_sm = st.canvas.px(8.0);

        let gap_md = st.canvas.px(10.0);

        match vm.tab {
            Tab::Live => {

                if vm.sessions.is_empty() {

                    let empty_h = st.canvas.px(74.0);

                    let card = Rect::new(content_x, cur_y, content_w, empty_h);

                    st.canvas
                        .rrect(card, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                    st.canvas.draw_text(
                        "当前无活动远程测试",
                        Rect::new(card.x, card.y + st.canvas.px(15.0), card.w, st.canvas.px(20.0)),
                        FontRole::SansMedium,
                        theme::TEXT_MAIN,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );

                    st.canvas.draw_text(
                        "台式机启动测试会话后将在此处置顶展示",
                        Rect::new(card.x, card.y + st.canvas.px(38.0), card.w, st.canvas.px(18.0)),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );

                    cur_y += empty_h + gap_md;
                } else {

                    for (idx, s) in vm.sessions.iter().enumerate() {

                        let ch = st.canvas.px(108.0);

                        let card = Rect::new(content_x, cur_y, content_w, ch);

                        st.canvas.rrect(
                            card,
                            card_r,
                            Some(theme::ACTIVE_CARD_BG),
                            Some((1.0, theme::ACTIVE_CARD_BORDER)),
                        );

                        let inner_x = card.x + st.canvas.px(12.0);

                        let inner_w = card.w - st.canvas.px(24.0);

                        let head = format!("活动测试会话 · 批次 #{}", s.batch);

                        st.canvas.draw_text(
                            &head,
                            Rect::new(
                                inner_x,
                                card.y + st.canvas.px(9.0),
                                inner_w - st.canvas.px(64.0),
                                st.canvas.px(20.0),
                            ),
                            FontRole::SansMedium,
                            theme::TEXT_SKY,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                        );

                        let (stw, _) = st.canvas.measure_text(&s.state, FontRole::Mono);

                        let badge_w = stw + st.canvas.px(12.0);

                        let badge_rect = Rect::new(
                            inner_x + inner_w - badge_w,
                            card.y + st.canvas.px(9.0),
                            badge_w,
                            st.canvas.px(20.0),
                        );

                        st.canvas.rrect(
                            badge_rect,
                            4.0 * self.scale as f32,
                            Some(super::canvas::Rgba::rgb(0x183956)),
                            None,
                        );

                        st.canvas.draw_text(
                            &s.state,
                            badge_rect,
                            FontRole::Mono,
                            theme::TEXT_SKY,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );

                        let path_box = Rect::new(inner_x, card.y + st.canvas.px(35.0), inner_w, st.canvas.px(28.0));

                        st.canvas.rrect(
                            path_box,
                            6.0 * self.scale as f32,
                            Some(theme::CODE_BOX_BG),
                            Some((1.0, theme::DIVIDER)),
                        );

                        st.canvas.draw_text(
                            &s.workdir,
                            path_box.inset(st.canvas.px(8.0), 0),
                            FontRole::MonoMedium,
                            theme::TEXT_MAIN,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
                        );

                        let stop_act = Hit::StopSession(idx);

                        let stop_w = st.canvas.button_width(Some(Icon::Stop), "结束测试");

                        let stop_rect =
                            Rect::new(inner_x + inner_w - stop_w, card.y + st.canvas.px(71.0), stop_w, btn_h);

                        let peer_txt = format!("控制端：{}", s.peer);

                        st.canvas.draw_text(
                            &peer_txt,
                            Rect::new(inner_x, stop_rect.y, inner_w - stop_w - gap_sm, btn_h),
                            FontRole::Sans,
                            theme::TEXT_SUB,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );

                        st.canvas.draw_button(
                            stop_rect,
                            ButtonRole::Warning,
                            resolve_state(stop_act, hovered, pressed),
                            Some(Icon::Stop),
                            "结束测试",
                        );

                        body_hits.push((stop_rect, stop_act));

                        cur_y += ch + gap_md;
                    }
                }

                // Endpoint & Fingerprint Unified Card
                let row_h = st.canvas.px(54.0);

                let ep_card = Rect::new(content_x, cur_y, content_w, row_h * 2);

                st.canvas
                    .rrect(ep_card, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                st.canvas
                    .hline(ep_card.x + 1, ep_card.right() - 1, ep_card.y + row_h, theme::DIVIDER);

                for (row_i, (label, val, kind)) in [
                    ("局域网监听地址", vm.address, CopyKind::Address),
                    ("本机 SHA-256 指纹", vm.fingerprint, CopyKind::Fingerprint),
                ]
                .into_iter()
                .enumerate()
                {

                    let ry = ep_card.y + (row_i as i32) * row_h;

                    let copy_rect = Rect::new(
                        ep_card.right() - st.canvas.px(10.0) - btn_h,
                        ry + (row_h - btn_h) / 2,
                        btn_h,
                        btn_h,
                    );

                    let text_w = copy_rect.x - ep_card.x - st.canvas.px(20.0);

                    st.canvas.draw_text(
                        label,
                        Rect::new(
                            ep_card.x + st.canvas.px(12.0),
                            ry + st.canvas.px(7.0),
                            text_w,
                            st.canvas.px(18.0),
                        ),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    st.canvas.draw_text(
                        val,
                        Rect::new(
                            ep_card.x + st.canvas.px(12.0),
                            ry + st.canvas.px(26.0),
                            text_w,
                            st.canvas.px(20.0),
                        ),
                        FontRole::MonoMedium,
                        theme::TEXT_MAIN,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );

                    let act = Hit::Copy(kind);

                    let ic = if vm.copied == Some(kind) {

                        Icon::Check
                    } else {

                        Icon::Copy
                    };

                    st.canvas.draw_button(
                        copy_rect,
                        ButtonRole::Secondary,
                        resolve_state(act, hovered, pressed),
                        Some(ic),
                        "",
                    );

                    body_hits.push((copy_rect, act));
                }

                cur_y += ep_card.h + gap_md;

                // Trusted Devices Row with Same-Style Left-Icon Manage Pairing Button
                let tr_h = st.canvas.px(46.0);

                let tr_card = Rect::new(content_x, cur_y, content_w, tr_h);

                st.canvas
                    .rrect(tr_card, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                let pair_btn_txt = match vm.invitation {
                    Some((code, _, _)) => format!("配对码 {code}"),
                    None => "管理配对".into(),
                };

                let manage_act = Hit::SwitchTab(Tab::Access);

                let manage_w = st.canvas.button_width(Some(Icon::Link), &pair_btn_txt);

                let manage_rect = Rect::new(
                    tr_card.right() - st.canvas.px(10.0) - manage_w,
                    tr_card.y + (tr_h - btn_h) / 2,
                    manage_w,
                    btn_h,
                );

                let (lw, _) = st.canvas.measure_text("已信任设备：", FontRole::Sans);

                st.canvas.draw_text(
                    "已信任设备：",
                    Rect::new(tr_card.x + st.canvas.px(12.0), tr_card.y, lw + 2, tr_h),
                    FontRole::Sans,
                    theme::TEXT_SUB,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                let count_txt = format!("{} 台", vm.peers.len());

                st.canvas.draw_text(
                    &count_txt,
                    Rect::new(
                        tr_card.x + st.canvas.px(12.0) + lw,
                        tr_card.y,
                        manage_rect.x - tr_card.x - lw - st.canvas.px(18.0),
                        tr_h,
                    ),
                    FontRole::SansMedium,
                    theme::TEXT_MAIN,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                st.canvas.draw_button(
                    manage_rect,
                    ButtonRole::Secondary,
                    resolve_state(manage_act, hovered, pressed),
                    Some(Icon::Link),
                    &pair_btn_txt,
                );

                body_hits.push((manage_rect, manage_act));

                cur_y += tr_h;
            },

            Tab::Mcp => {

                let draw_form = |canvas: &mut Canvas,
                                 y_top: i32,
                                 d: &DraftCard<'_>,
                                 hits: &mut Vec<(Rect, Hit)>,
                                 name_focused: bool,
                                 cmd_focused: bool|
                 -> (i32, Rect, Rect, &'static str, Rect) {

                    let pad = canvas.px(12.0);

                    let head_h = canvas.px(18.0);

                    let lbl_h = canvas.px(16.0);

                    let lbl_gap = canvas.px(3.0);

                    let input_h = canvas.px(28.0);

                    let row_gap = canvas.px(10.0);

                    let err_extra = if d.error.is_some() { canvas.px(22.0) } else { 0 };

                    let head_off = canvas.px(10.0);

                    let row1_lbl_off = head_off + head_h + canvas.px(6.0);

                    let row1_in_off = row1_lbl_off + lbl_h + lbl_gap;

                    let row2_lbl_off = row1_in_off + input_h + row_gap;

                    let track_off = row2_lbl_off + lbl_h + lbl_gap;

                    let row3_lbl_off = track_off + input_h + row_gap;

                    let cmd_off = row3_lbl_off + lbl_h + lbl_gap;

                    let foot_line_off = cmd_off + input_h + err_extra + canvas.px(12.0);

                    let act_off = foot_line_off + canvas.px(10.0);

                    let card_h = act_off + btn_h + pad;

                    let card = Rect::new(content_x, y_top, content_w, card_h);

                    canvas.rrect(
                        card,
                        card_r,
                        Some(theme::CARD_EDIT_BG),
                        Some((1.2, theme::CARD_EDIT_BORDER)),
                    );

                    let ix = card.x + pad;

                    let iw = card.w - pad * 2;

                    let heading = if d.is_new {

                        "新建 MCP 卡片"
                    } else {

                        "编辑 MCP 卡片"
                    };

                    canvas.draw_text(
                        heading,
                        Rect::new(ix, card.y + head_off, iw, head_h),
                        FontRole::SansMedium,
                        theme::TEXT_TEAL,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    // Row 1: MCP Name (58%) & Scope (42%)
                    let row1_lbl_y = card.y + row1_lbl_off;

                    let col_gap = canvas.px(8.0);

                    let name_w = (iw - col_gap) * 58 / 100;

                    let scope_w = iw - col_gap - name_w;

                    let scope_x = ix + name_w + col_gap;

                    canvas.draw_text(
                        "MCP 名称",
                        Rect::new(ix, row1_lbl_y, name_w, lbl_h),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    canvas.draw_text(
                        "作用域",
                        Rect::new(scope_x, row1_lbl_y, scope_w, lbl_h),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    let row1_in_y = card.y + row1_in_off;

                    let name_box = Rect::new(ix, row1_in_y, name_w, input_h);

                    let name_border = if name_focused {

                        theme::INPUT_FOCUS
                    } else {

                        theme::INPUT_BORDER
                    };

                    canvas.rrect(
                        name_box,
                        6.0 * self.scale as f32,
                        Some(theme::INPUT_BG),
                        Some((1.0, name_border)),
                    );

                    hits.push((name_box, Hit::FocusInput(InputField::McpName)));

                    let scope_box = Rect::new(scope_x, row1_in_y, scope_w, input_h);

                    let scope_act = Hit::ToggleScopeMenu;

                    let scope_border = if d.scope_open {

                        theme::INPUT_FOCUS
                    } else if resolve_state(scope_act, hovered, pressed) != WidgetState::Normal {

                        theme::INPUT_HOVER
                    } else {

                        theme::INPUT_BORDER
                    };

                    canvas.rrect(
                        scope_box,
                        6.0 * self.scale as f32,
                        Some(theme::INPUT_BG),
                        Some((1.0, scope_border)),
                    );

                    canvas.draw_text(
                        d.scope,
                        Rect::new(
                            scope_box.x + canvas.px(8.0),
                            scope_box.y,
                            scope_box.w - canvas.px(24.0),
                            scope_box.h,
                        ),
                        FontRole::Mono,
                        theme::TEXT_MAIN,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    canvas.draw_icon(
                        if d.scope_open {

                            Icon::ChevronUp
                        } else {

                            Icon::ChevronDown
                        },
                        scope_box.right() as f32 - canvas.px(12.0) as f32,
                        scope_box.y as f32 + scope_box.h as f32 * 0.5,
                        13.0 * self.scale as f32,
                        theme::TEXT_SUB,
                    );

                    hits.push((scope_box, scope_act));

                    // Row 2: Run Mode (stdio | http | sse)
                    let row2_lbl_y = card.y + row2_lbl_off;

                    canvas.draw_text(
                        "运行方式",
                        Rect::new(ix, row2_lbl_y, iw, lbl_h),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    let track = Rect::new(ix, card.y + track_off, iw, input_h);

                    canvas.rrect(
                        track,
                        7.0 * self.scale as f32,
                        Some(theme::SEG_TRACK_BG),
                        Some((1.0, theme::DIVIDER)),
                    );

                    let seg_pad = canvas.px(2.0);

                    let seg_w = (track.w - seg_pad * 2) / 3;

                    for (si, (raw_tr, disp_tr)) in [("stdio", "stdio"), ("streamable_http", "http"), ("sse", "sse")]
                        .into_iter()
                        .enumerate()
                    {

                        let sx = track.x + seg_pad + (si as i32) * seg_w;

                        let sw = if si == 2 { track.right() - seg_pad - sx } else { seg_w };

                        let srect = Rect::new(sx, track.y + seg_pad, sw, track.h - seg_pad * 2);

                        let active = d.transport == raw_tr;

                        if active {

                            canvas.rrect(srect, 5.0 * self.scale as f32, Some(theme::PRIMARY_BG), None);
                        }

                        canvas.draw_text(
                            disp_tr,
                            srect,
                            FontRole::MonoMedium,
                            if active { theme::WHITE } else { theme::TEXT_SUB },
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );

                        hits.push((srect, Hit::PickTransport(raw_tr)));
                    }

                    // Row 3: Command or URL
                    let row3_lbl_y = card.y + row3_lbl_off;

                    let is_stdio = d.transport == "stdio";

                    let (field_lbl, placeholder) = if is_stdio {

                        ("命令", "C:\\Tools\\bridge.exe --arg")
                    } else {

                        ("URL", "http://127.0.0.1:12463/mcp")
                    };

                    canvas.draw_text(
                        field_lbl,
                        Rect::new(ix, row3_lbl_y, iw, lbl_h),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    let cmd_box = Rect::new(ix, card.y + cmd_off, iw, input_h);

                    let cmd_border = if cmd_focused {

                        theme::INPUT_FOCUS
                    } else {

                        theme::INPUT_BORDER
                    };

                    canvas.rrect(
                        cmd_box,
                        6.0 * self.scale as f32,
                        Some(theme::INPUT_BG),
                        Some((1.0, cmd_border)),
                    );

                    hits.push((cmd_box, Hit::FocusInput(InputField::McpTarget)));

                    if let Some(err) = d.error {

                        canvas.draw_text(
                            err,
                            Rect::new(ix, cmd_box.bottom() + canvas.px(5.0), iw, canvas.px(18.0)),
                            FontRole::Sans,
                            theme::TEXT_ROSE,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );
                    }

                    let foot_top = card.y + foot_line_off;

                    canvas.hline(ix, ix + iw, foot_top, theme::DIVIDER);

                    let act_y = card.y + act_off;

                    if !d.is_new
                        && let Some(edit_idx) = d.index
                    {

                        let del_act = Hit::DeleteMcp(edit_idx);

                        let del_w = canvas.button_width(Some(Icon::Trash), "删除");

                        let del_rect = Rect::new(ix, act_y, del_w, btn_h);

                        canvas.draw_button(
                            del_rect,
                            ButtonRole::Warning,
                            resolve_state(del_act, hovered, pressed),
                            Some(Icon::Trash),
                            "删除",
                        );

                        hits.push((del_rect, del_act));
                    }

                    let save_w = canvas.button_width(None, "保存");

                    let cancel_w = canvas.button_width(None, "取消");

                    let save_rect = Rect::new(ix + iw - save_w, act_y, save_w, btn_h);

                    let cancel_rect = Rect::new(save_rect.x - canvas.px(6.0) - cancel_w, act_y, cancel_w, btn_h);

                    canvas.draw_button(
                        cancel_rect,
                        ButtonRole::Secondary,
                        resolve_state(Hit::CancelMcp, hovered, pressed),
                        None,
                        "取消",
                    );

                    canvas.draw_button(
                        save_rect,
                        ButtonRole::Primary,
                        resolve_state(Hit::SaveMcp, hovered, pressed),
                        None,
                        "保存",
                    );

                    hits.push((cancel_rect, Hit::CancelMcp));

                    hits.push((save_rect, Hit::SaveMcp));

                    (card_h, name_box, cmd_box, placeholder, scope_box)
                };

                let name_focused = self.mcp_name.focused();

                let cmd_focused = self.mcp_cmd.focused();

                for (idx, m) in vm.mcps.iter().enumerate() {

                    if let Some(d) = &vm.draft
                        && !d.is_new
                        && d.index == Some(idx)
                    {

                        let (ch, nb, cb, ph, sb) =
                            draw_form(&mut st.canvas, cur_y, d, &mut body_hits, name_focused, cmd_focused);

                        name_edit_rect = Some(nb);

                        cmd_edit_rect = Some((cb, ph));

                        if d.scope_open {

                            scope_popup_anchor = Some((sb, d.scope.to_owned()));
                        }

                        cur_y += ch + gap_sm;

                        continue;
                    }

                    let has_status = !matches!(m.probe, ProbeStatus::Idle);

                    let ch = if has_status {

                        st.canvas.px(88.0)
                    } else {

                        st.canvas.px(68.0)
                    };

                    let card = Rect::new(content_x, cur_y, content_w, ch);

                    st.canvas
                        .rrect(card, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                    let ix = card.x + st.canvas.px(11.0);

                    let iw = card.w - st.canvas.px(22.0);

                    let row_y = card.y + st.canvas.px(9.0);

                    let edit_act = Hit::EditMcp(idx);

                    let edit_rect = Rect::new(ix + iw - btn_h, row_y, btn_h, btn_h);

                    let probe_lbl = if matches!(m.probe, ProbeStatus::Testing) {

                        "探测中…"
                    } else {

                        "测试连接"
                    };

                    let test_act = Hit::TestMcp(idx);

                    let test_w = st.canvas.button_width(None, probe_lbl);

                    let test_rect = Rect::new(edit_rect.x - st.canvas.px(6.0) - test_w, row_y, test_w, btn_h);

                    st.canvas.draw_button(
                        test_rect,
                        ButtonRole::Secondary,
                        resolve_state(test_act, hovered, pressed),
                        None,
                        probe_lbl,
                    );

                    st.canvas.draw_button(
                        edit_rect,
                        ButtonRole::Secondary,
                        resolve_state(edit_act, hovered, pressed),
                        Some(Icon::Edit),
                        "",
                    );

                    body_hits.push((test_rect, test_act));

                    body_hits.push((edit_rect, edit_act));

                    // Name + Transport Pill + Scope Pill
                    let max_left = test_rect.x - ix - st.canvas.px(8.0);

                    let (nw, _) = st.canvas.measure_text(&m.name, FontRole::MonoMedium);

                    let name_draw_w = nw.min((max_left - st.canvas.px(96.0)).max(st.canvas.px(44.0)));

                    st.canvas.draw_text(
                        &m.name,
                        Rect::new(ix, row_y, name_draw_w + 2, btn_h),
                        FontRole::MonoMedium,
                        theme::TEXT_MAIN,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );

                    let mut px_x = ix + name_draw_w + st.canvas.px(6.0);

                    let tr_short = if m.transport == "streamable_http" {

                        "http"
                    } else {

                        m.transport.as_str()
                    };

                    for tag in [tr_short, m.scope.as_str()] {

                        let (tw, _) = st.canvas.measure_text(tag, FontRole::Mono);

                        let pw = tw + st.canvas.px(10.0);

                        let ph = st.canvas.px(20.0);

                        if px_x + pw <= test_rect.x - st.canvas.px(4.0) {

                            let prect = Rect::new(px_x, row_y + (btn_h - ph) / 2, pw, ph);

                            st.canvas
                                .rrect(prect, 4.0 * self.scale as f32, Some(theme::PILL_BG), None);

                            st.canvas.draw_text(
                                tag,
                                prect,
                                FontRole::Mono,
                                theme::TEXT_SUB,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                            );

                            px_x += pw + st.canvas.px(5.0);
                        }
                    }

                    st.canvas.draw_text(
                        &m.summary,
                        Rect::new(ix, card.y + st.canvas.px(41.0), iw, st.canvas.px(18.0)),
                        FontRole::Mono,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
                    );

                    match &m.probe {
                        ProbeStatus::Ok(tools) => {

                            let msg = format!("● 连接正常 · 提供 {tools} 个工具");

                            st.canvas.draw_text(
                                &msg,
                                Rect::new(ix, card.y + st.canvas.px(63.0), iw, st.canvas.px(18.0)),
                                FontRole::SansMedium,
                                theme::TEXT_EMERALD,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                            );
                        },
                        ProbeStatus::Err(err) => {

                            st.canvas.draw_text(
                                err,
                                Rect::new(ix, card.y + st.canvas.px(63.0), iw, st.canvas.px(18.0)),
                                FontRole::Sans,
                                theme::TEXT_ROSE,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                            );
                        },
                        _ => {},
                    }

                    cur_y += ch + gap_sm;
                }

                if let Some(d) = &vm.draft
                    && d.is_new
                {

                    let (ch, nb, cb, ph, sb) =
                        draw_form(&mut st.canvas, cur_y, d, &mut body_hits, name_focused, cmd_focused);

                    name_edit_rect = Some(nb);

                    cmd_edit_rect = Some((cb, ph));

                    if d.scope_open {

                        scope_popup_anchor = Some((sb, d.scope.to_owned()));
                    }

                    cur_y += ch;
                } else {

                    // Bottom Dashed "+ 新建" Slot (distinct non-primary style!)
                    let slot_h = st.canvas.px(36.0);

                    let slot_rect = Rect::new(content_x, cur_y, content_w, slot_h);

                    let slot_state = resolve_state(Hit::NewMcp, hovered, pressed);

                    let (s_bg, s_border, s_fg) = if slot_state == WidgetState::Normal {

                        (theme::SLOT_BG, theme::SLOT_BORDER, theme::TEXT_SUB)
                    } else {

                        (theme::SLOT_HOVER_BG, theme::PRIMARY_BORDER, theme::TEXT_TEAL)
                    };

                    st.canvas.dashed_rrect(
                        slot_rect,
                        card_r,
                        s_bg,
                        s_border,
                        5.0 * self.scale as f32,
                        4.0 * self.scale as f32,
                    );

                    let (ntw, _) = st.canvas.measure_text("新建", FontRole::SansMedium);

                    let ic_sz = 13.0 * self.scale as f32;

                    let total_w = ic_sz.round() as i32 + st.canvas.px(5.0) + ntw;

                    let sx = slot_rect.x + (slot_rect.w - total_w) / 2;

                    let sy = slot_rect.y as f32 + slot_h as f32 * 0.5;

                    st.canvas
                        .draw_icon(Icon::Plus, sx as f32 + ic_sz * 0.5, sy, ic_sz, s_fg);

                    st.canvas.draw_text(
                        "新建",
                        Rect::new(
                            sx + ic_sz.round() as i32 + st.canvas.px(5.0),
                            slot_rect.y,
                            ntw + 4,
                            slot_h,
                        ),
                        FontRole::SansMedium,
                        s_fg,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    body_hits.push((slot_rect, Hit::NewMcp));

                    cur_y += slot_h;
                }
            },

            Tab::Access => {

                // 1. Pairing Card
                let pair_h = if vm.invitation.is_some() {

                    st.canvas.px(116.0)
                } else {

                    st.canvas.px(88.0)
                };

                let pair_card = Rect::new(content_x, cur_y, content_w, pair_h);

                let (p_bg, p_border, p_title, p_title_col) = if vm.invitation.is_some() {

                    (
                        theme::PAIR_CARD_BG,
                        theme::PAIR_CARD_BORDER,
                        "一次性配对已开启",
                        theme::TEXT_AMBER,
                    )
                } else {

                    (theme::CARD_BG, theme::CARD_BORDER, "新设备配对", theme::TEXT_MAIN)
                };

                st.canvas.rrect(pair_card, card_r, Some(p_bg), Some((1.0, p_border)));

                let ix = pair_card.x + st.canvas.px(12.0);

                let iw = pair_card.w - st.canvas.px(24.0);

                let top_y = pair_card.y + st.canvas.px(9.0);

                let (inv_role, inv_lbl) = if vm.invitation.is_some() {

                    (ButtonRole::Secondary, "关闭配对")
                } else {

                    (ButtonRole::Primary, "开始配对")
                };

                let inv_w = st.canvas.button_width(None, inv_lbl);

                let inv_rect = Rect::new(ix + iw - inv_w, top_y, inv_w, btn_h);

                st.canvas.draw_text(
                    p_title,
                    Rect::new(ix, top_y, iw - inv_w - gap_sm, btn_h),
                    FontRole::SansMedium,
                    p_title_col,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                st.canvas.draw_button(
                    inv_rect,
                    inv_role,
                    resolve_state(Hit::ToggleInvite, hovered, pressed),
                    None,
                    inv_lbl,
                );

                body_hits.push((inv_rect, Hit::ToggleInvite));

                if let Some((code, left, attempts)) = vm.invitation {

                    let cbox = Rect::new(ix, top_y + btn_h + st.canvas.px(8.0), iw, st.canvas.px(60.0));

                    st.canvas.rrect(
                        cbox,
                        8.0 * self.scale as f32,
                        Some(theme::CODE_BOX_BG),
                        Some((1.0, theme::PAIR_CARD_BORDER)),
                    );

                    st.canvas.draw_text(
                        code,
                        Rect::new(cbox.x, cbox.y + st.canvas.px(4.0), cbox.w, st.canvas.px(30.0)),
                        FontRole::MonoCode,
                        theme::TEXT_AMBER,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );

                    let meta = format!("剩余 {left}s · 最多 {attempts} 次尝试");

                    st.canvas.draw_text(
                        &meta,
                        Rect::new(cbox.x, cbox.y + st.canvas.px(35.0), cbox.w, st.canvas.px(18.0)),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                } else {

                    st.canvas.draw_text(
                        "配对即授权控制端以当前用户身份执行命令、同步文件和更新程序。",
                        Rect::new(ix, top_y + btn_h + st.canvas.px(6.0), iw, st.canvas.px(36.0)),
                        FontRole::Sans,
                        theme::TEXT_SUB,
                        DT_LEFT | DT_WORDBREAK,
                    );
                }

                cur_y += pair_h + gap_md;

                // 2. Paired Controllers Section
                let sec_lbl = format!("已配对控制端 ({})", vm.peers.len());

                st.canvas.draw_text(
                    &sec_lbl,
                    Rect::new(content_x + st.canvas.px(2.0), cur_y, content_w, st.canvas.px(18.0)),
                    FontRole::SansMedium,
                    theme::TEXT_SUB,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                cur_y += st.canvas.px(22.0);

                if vm.peers.is_empty() {

                    st.canvas.draw_text(
                        "暂无已配对设备",
                        Rect::new(content_x + st.canvas.px(4.0), cur_y, content_w, st.canvas.px(22.0)),
                        FontRole::Sans,
                        theme::TEXT_MUTED,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    cur_y += st.canvas.px(28.0);
                } else {

                    for (idx, peer_id) in vm.peers.iter().enumerate() {

                        let peer_name = String::new();

                        let ph = st.canvas.px(52.0);

                        let pcard = Rect::new(content_x, cur_y, content_w, ph);

                        st.canvas
                            .rrect(pcard, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                        let rev_act = Hit::RevokePeer(idx);

                        let rev_w = st.canvas.button_width(Some(Icon::Unlink), "取消配对");

                        let rev_rect = Rect::new(
                            pcard.right() - st.canvas.px(10.0) - rev_w,
                            pcard.y + (ph - btn_h) / 2,
                            rev_w,
                            btn_h,
                        );

                        let pw = rev_rect.x - pcard.x - st.canvas.px(18.0);

                        let title = if !peer_name.is_empty() {

                            peer_name.as_str()
                        } else if peer_id.len() >= 12 {

                            &peer_id[..12]
                        } else {

                            peer_id.as_str()
                        };

                        st.canvas.draw_text(
                            title,
                            Rect::new(
                                pcard.x + st.canvas.px(12.0),
                                pcard.y + st.canvas.px(7.0),
                                pw,
                                st.canvas.px(18.0),
                            ),
                            FontRole::SansMedium,
                            theme::TEXT_MAIN,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );

                        st.canvas.draw_text(
                            peer_id,
                            Rect::new(
                                pcard.x + st.canvas.px(12.0),
                                pcard.y + st.canvas.px(26.0),
                                pw,
                                st.canvas.px(18.0),
                            ),
                            FontRole::Mono,
                            theme::TEXT_SUB,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );

                        st.canvas.draw_button(
                            rev_rect,
                            ButtonRole::Warning,
                            resolve_state(rev_act, hovered, pressed),
                            Some(Icon::Unlink),
                            "取消配对",
                        );

                        body_hits.push((rev_rect, rev_act));

                        cur_y += ph + gap_sm;
                    }

                    cur_y += st.canvas.px(2.0);
                }

                // 3. Network & Autostart Settings Card (3 rows)
                let srow_h = st.canvas.px(42.0);

                let scard = Rect::new(content_x, cur_y, content_w, srow_h * 3);

                st.canvas
                    .rrect(scard, card_r, Some(theme::CARD_BG), Some((1.0, theme::CARD_BORDER)));

                st.canvas
                    .hline(scard.x + 1, scard.right() - 1, scard.y + srow_h, theme::DIVIDER);

                st.canvas
                    .hline(scard.x + 1, scard.right() - 1, scard.y + srow_h * 2, theme::DIVIDER);

                // Row 1: TCP Port + conditional Save button
                let port_text = self.port.value();

                let port_changed = port_text.trim().parse::<u16>().ok() != Some(vm.saved_port);

                let mut right_edge = scard.right() - st.canvas.px(12.0);

                if port_changed {

                    let sp_w = st.canvas.button_width(None, "保存");

                    let sp_rect = Rect::new(right_edge - sp_w, scard.y + (srow_h - btn_h) / 2, sp_w, btn_h);

                    st.canvas.draw_button(
                        sp_rect,
                        ButtonRole::Primary,
                        resolve_state(Hit::SavePort, hovered, pressed),
                        None,
                        "保存",
                    );

                    body_hits.push((sp_rect, Hit::SavePort));

                    right_edge = sp_rect.x - st.canvas.px(6.0);
                }

                let pbox_w = st.canvas.px(74.0);

                let pbox = Rect::new(right_edge - pbox_w, scard.y + (srow_h - btn_h) / 2, pbox_w, btn_h);

                let p_border = if self.port.focused() {

                    theme::INPUT_FOCUS
                } else {

                    theme::INPUT_BORDER
                };

                st.canvas.rrect(
                    pbox,
                    6.0 * self.scale as f32,
                    Some(theme::INPUT_BG),
                    Some((1.0, p_border)),
                );

                body_hits.push((pbox, Hit::FocusInput(InputField::Port)));

                port_edit_rect = Some(pbox);

                st.canvas.draw_text(
                    "TCP 监听端口",
                    Rect::new(
                        scard.x + st.canvas.px(12.0),
                        scard.y,
                        pbox.x - scard.x - st.canvas.px(18.0),
                        srow_h,
                    ),
                    FontRole::Sans,
                    theme::TEXT_MAIN,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                // Row 2 & Row 3: Custom Symmetric Toggle Switches
                let sw_w = st.canvas.px(36.0);

                let sw_h = st.canvas.px(20.0);

                for (ri, (lbl, on, act)) in [
                    ("允许局域网发现", vm.discovery, Hit::ToggleDiscovery),
                    ("登录 Windows 时自启", vm.autostart, Hit::ToggleAutostart),
                ]
                .into_iter()
                .enumerate()
                {

                    let ry = scard.y + (ri as i32 + 1) * srow_h;

                    let row_rect = Rect::new(scard.x, ry, scard.w, srow_h);

                    st.canvas.draw_text(
                        lbl,
                        Rect::new(
                            scard.x + st.canvas.px(12.0),
                            ry,
                            scard.w - sw_w - st.canvas.px(28.0),
                            srow_h,
                        ),
                        FontRole::Sans,
                        theme::TEXT_MAIN,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    let sw_rect = Rect::new(
                        scard.right() - st.canvas.px(12.0) - sw_w,
                        ry + (srow_h - sw_h) / 2,
                        sw_w,
                        sw_h,
                    );

                    st.canvas.draw_toggle(sw_rect, on);

                    body_hits.push((row_rect, act));
                }

                cur_y += scard.h;
            },
        }

        // Update scroll bounds
        let content_total_h = (cur_y + scroll_y) - (body.y + top_pad) + top_pad * 2;

        st.max_scroll = (content_total_h - body.h).max(0);

        if st.pin_bottom {

            st.pin_bottom = false;

            if st.scroll_y != st.max_scroll {

                st.scroll_y = st.max_scroll;

                drop(st);

                self.render(vm);

                return;
            }
        }

        if st.scroll_y > st.max_scroll {

            st.scroll_y = st.max_scroll;
        }

        // Draw subtle scrollbar thumb if needed
        if st.max_scroll > 0 {

            let track_h = body.h - st.canvas.px(8.0);

            let thumb_h = ((body.h as f32 / content_total_h as f32) * track_h as f32)
                .round()
                .max(st.canvas.px(24.0) as f32) as i32;

            let thumb_y = body.y
                + st.canvas.px(4.0)
                + ((st.scroll_y as f32 / st.max_scroll as f32) * (track_h - thumb_h) as f32).round() as i32;

            let thumb = Rect::new(w - st.canvas.px(5.0), thumb_y, st.canvas.px(3.0), thumb_h);

            st.canvas
                .rrect(thumb, 1.5 * self.scale as f32, Some(theme::SECONDARY_BORDER), None);
        }

        // Sync Native EDIT child positions (only mounted when focused; otherwise rendered cleanly on canvas!)
        let in_pad_x = st.canvas.px(8.0);

        let (_, mono_h) = st.canvas.measure_text("Ag", FontRole::Mono);

        if let Some(nb) = name_edit_rect
            && scope_popup_anchor.is_none()
            && self.mcp_name.focused()
        {

            self.mcp_name.place_focused(nb, body, in_pad_x, mono_h);
        } else {

            self.mcp_name.hide();

            if let Some(nb) = name_edit_rect {

                let val = self.mcp_name.value();

                let (txt, col) = if val.is_empty() {

                    ("mcp_name", theme::TEXT_MUTED)
                } else {

                    (val.as_str(), theme::TEXT_MAIN)
                };

                st.canvas.draw_text(
                    txt,
                    nb.inset(in_pad_x, 0),
                    FontRole::Mono,
                    col,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
        }

        if let Some((cb, _)) = cmd_edit_rect
            && scope_popup_anchor.is_none()
            && self.mcp_cmd.focused()
        {

            self.mcp_cmd.place_focused(cb, body, in_pad_x, mono_h);
        } else {

            self.mcp_cmd.hide();

            if let Some((cb, ph)) = cmd_edit_rect {

                let val = self.mcp_cmd.value();

                let (txt, col) = if val.is_empty() {

                    (ph, theme::TEXT_MUTED)
                } else {

                    (val.as_str(), theme::TEXT_MAIN)
                };

                st.canvas.draw_text(
                    txt,
                    cb.inset(in_pad_x, 0),
                    FontRole::Mono,
                    col,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
                );
            }
        }

        if let Some(pb) = port_edit_rect
            && self.port.focused()
        {

            self.port.place_focused(pb, body, in_pad_x, mono_h);
        } else {

            self.port.hide();

            if let Some(pb) = port_edit_rect {

                let val = self.port.value();

                st.canvas.draw_text(
                    &val,
                    pb.inset(in_pad_x, 0),
                    FontRole::Mono,
                    theme::TEXT_MAIN,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }

        // Render Custom Themed Scope Dropdown Overlay on top of body if open
        let mut overlay_hits: Vec<(Rect, Hit)> = Vec::new();

        if let Some((anchor, current_scope)) = scope_popup_anchor {

            let item_h = st.canvas.px(30.0);

            let menu_pad = st.canvas.px(4.0);

            let menu_h = item_h * 2 + menu_pad * 2 + st.canvas.px(2.0);

            let menu_rect = Rect::new(anchor.x, anchor.bottom() + st.canvas.px(4.0), anchor.w, menu_h);

            st.canvas.rrect(
                menu_rect,
                8.0 * self.scale as f32,
                Some(theme::HDR_BG),
                Some((1.0, theme::SECONDARY_BORDER)),
            );

            for (oi, (val, hint)) in [("project", "随项目"), ("device", "整机")].into_iter().enumerate() {

                let iy = menu_rect.y + menu_pad + (oi as i32) * (item_h + st.canvas.px(2.0));

                let irect = Rect::new(menu_rect.x + menu_pad, iy, menu_rect.w - menu_pad * 2, item_h);

                let pick_act = Hit::PickScope(val);

                let active = current_scope == val;

                let hov = resolve_state(pick_act, hovered, pressed) != WidgetState::Normal;

                if active {

                    st.canvas
                        .rrect(irect, 5.0 * self.scale as f32, Some(theme::PRIMARY_BG), None);
                } else if hov {

                    st.canvas
                        .rrect(irect, 5.0 * self.scale as f32, Some(theme::SECONDARY_BG), None);
                }

                st.canvas.draw_text(
                    val,
                    Rect::new(
                        irect.x + st.canvas.px(8.0),
                        irect.y,
                        irect.w - st.canvas.px(16.0),
                        irect.h,
                    ),
                    FontRole::MonoMedium,
                    if active { theme::WHITE } else { theme::TEXT_MAIN },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                st.canvas.draw_text(
                    hint,
                    Rect::new(
                        irect.x + st.canvas.px(8.0),
                        irect.y,
                        irect.w - st.canvas.px(16.0),
                        irect.h,
                    ),
                    FontRole::Sans,
                    if active { theme::WHITE } else { theme::TEXT_SUB },
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );

                overlay_hits.push((irect, pick_act));
            }

            overlay_hits.push((Rect::new(0, 0, w, h), Hit::CloseScopeMenu));
        }

        // 3. Bottom 3-Segment Navigation Bar
        st.canvas.reset_clip();

        let foot_y = h - footer_h;

        st.canvas.fill_rect(Rect::new(0, foot_y, w, footer_h), theme::FTR_BG);

        st.canvas.hline(0, w, foot_y, theme::DIVIDER);

        let nav_pad_x = st.canvas.px(10.0);

        let nav_gap = st.canvas.px(6.0);

        let seg_w = (w - nav_pad_x * 2 - nav_gap * 2) / 3;

        let seg_h = st.canvas.px(32.0);

        let seg_y = foot_y + (footer_h - seg_h) / 2;

        let live_lbl = format!("概览 ({})", vm.sessions.len());

        let mcp_lbl = format!("MCP ({})", vm.mcps.len());

        let mut footer_hits = Vec::with_capacity(3);

        for (ti, (tab_val, ic, lbl)) in [
            (Tab::Live, Icon::Activity, live_lbl.as_str()),
            (Tab::Mcp, Icon::Server, mcp_lbl.as_str()),
            (Tab::Access, Icon::Shield, "配对与设置"),
        ]
        .into_iter()
        .enumerate()
        {

            let sx = nav_pad_x + (ti as i32) * (seg_w + nav_gap);

            let sw = if ti == 2 { w - nav_pad_x - sx } else { seg_w };

            let srect = Rect::new(sx, seg_y, sw, seg_h);

            let tab_act = Hit::SwitchTab(tab_val);

            let selected = vm.tab == tab_val;

            let hov = resolve_state(tab_act, hovered, pressed) != WidgetState::Normal;

            if selected {

                st.canvas
                    .rrect(srect, 8.0 * self.scale as f32, Some(theme::PRIMARY_BG), None);
            } else if hov {

                st.canvas
                    .rrect(srect, 8.0 * self.scale as f32, Some(theme::CARD_BG), None);
            }

            let fg = if selected {

                theme::WHITE
            } else if hov {

                theme::TEXT_MAIN
            } else {

                theme::TEXT_SUB
            };

            let (tw, _) = st.canvas.measure_text(lbl, FontRole::SansMedium);

            let ic_sz = 13.5 * self.scale as f32;

            let gap = st.canvas.px(5.0);

            let tot = ic_sz.round() as i32 + gap + tw;

            let tx = srect.x + (srect.w - tot) / 2;

            st.canvas.draw_icon(
                ic,
                tx as f32 + ic_sz * 0.5,
                srect.y as f32 + seg_h as f32 * 0.5,
                ic_sz,
                fg,
            );

            st.canvas.draw_text(
                lbl,
                Rect::new(tx + ic_sz.round() as i32 + gap, srect.y, tw + 4, seg_h),
                FontRole::SansMedium,
                fg,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            footer_hits.push((srect, tab_act));
        }

        // Outer fallback border (crisp 1px frame)
        st.canvas.rrect(
            Rect::new(0, 0, w, h),
            8.0 * self.scale as f32,
            None,
            Some((1.0, theme::WIN_BORDER)),
        );

        // Assemble Hit-Test Priority Order: Overlay -> Header -> Footer -> Clipped Body
        let mut all_hits = overlay_hits;

        all_hits.append(&mut header_hits);

        all_hits.append(&mut footer_hits);

        for (r, act) in body_hits {

            let cy0 = r.y.max(body.y);

            let cy1 = r.bottom().min(body.bottom());

            if cy1 > cy0 {

                all_hits.push((Rect::new(r.x, cy0, r.w, cy1 - cy0), act));
            }
        }

        st.hits = all_hits;

        drop(st);

        unsafe {

            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    pub fn next(&mut self) -> Result<Event> {

        if let Some(ev) = self.shared.borrow_mut().queue.pop_front() {

            return Ok(ev);
        }

        unsafe {

            let mut msg = MSG::default();

            loop {

                if let Some(ev) = self.shared.borrow_mut().queue.pop_front() {

                    return Ok(ev);
                }

                let result = GetMessageW(&mut msg, null_mut(), 0, 0);

                ensure!(result >= 0, io::Error::last_os_error());

                if result == 0 {

                    return Ok(Event::Quit);
                }

                if msg.hwnd == self.hwnd {

                    if msg.message == WM_TIMER {

                        return Ok(Event::Tick);
                    }

                    if msg.message == MENU_CMD {

                        let ev = match msg.wParam {
                            MENU_SHOW => Event::MenuShow,
                            MENU_INVITE => Event::MenuInvite,
                            MENU_LOG => Event::MenuLog,
                            MENU_EXIT => Event::MenuExit,
                            _ => continue,
                        };

                        return Ok(ev);
                    }

                    if msg.message == READD {

                        self.notify()?;

                        continue;
                    }
                }

                if msg.message == WM_KEYDOWN {

                    let vk = msg.wParam as u16;

                    if vk == VK_ESCAPE {

                        return Ok(Event::Escape);
                    }

                    if vk == VK_RETURN {

                        if msg.hwnd == self.port.hwnd {

                            return Ok(Event::Hit(Hit::SavePort));
                        }

                        if msg.hwnd == self.mcp_name.hwnd || msg.hwnd == self.mcp_cmd.hwnd {

                            return Ok(Event::Hit(Hit::SaveMcp));
                        }
                    }

                    if vk == VK_TAB {

                        if msg.hwnd == self.mcp_name.hwnd {

                            self.mcp_cmd.focus();

                            continue;
                        }

                        if msg.hwnd == self.mcp_cmd.hwnd {

                            self.mcp_name.focus();

                            continue;
                        }
                    }
                }

                TranslateMessage(&msg);

                DispatchMessageW(&msg);

                if let Some(ev) = self.shared.borrow_mut().queue.pop_front() {

                    return Ok(ev);
                }
            }
        }
    }
}
