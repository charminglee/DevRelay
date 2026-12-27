use std::cell::{Cell, RefCell};
use std::io;
use std::ptr::{null, null_mut, without_provenance};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Result, ensure};
use relay_windows::wide;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{CANCEL, EXIT, HIDE, INVITE, LOG, RELOAD, REVOKE, SAVE, SHOW, STOP, TEMPLATE, TEST};

const TRAY: u32 = WM_APP + 10;

const COMMAND: u32 = WM_APP + 11;

const READD: u32 = WM_APP + 12;

static TASKBAR: AtomicU32 = AtomicU32::new(0);

pub enum Event {
    Tick,
    Command(usize),
    Quit,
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

struct Icons {
    big:   [HICON; 3],
    small: [HICON; 3],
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

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {

    unsafe {

        match message {
            id if id != 0 && id == TASKBAR.load(Ordering::Relaxed) => {

                PostMessageW(hwnd, READD, 0, 0);

                0
            },
            WM_CLOSE => {

                ShowWindow(hwnd, SW_HIDE);

                0
            },
            WM_COMMAND if w & 0xFFFF != 0 && w >> 16 == 0 => {

                PostMessageW(hwnd, COMMAND, w & 0xFFFF, 0);

                0
            },
            TRAY => {

                match l as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {

                        PostMessageW(hwnd, COMMAND, SHOW, 0);
                    },
                    WM_RBUTTONUP => {

                        let menu = CreatePopupMenu();

                        if menu.is_null() {

                            return 0;
                        }

                        for (id, label) in [
                            (SHOW, "打开设置"),
                            (INVITE, "开始配对"),
                            (LOG, "查看日志"),
                            (EXIT, "退出执行端"),
                        ] {

                            AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
                        }

                        let mut pt = POINT::default();

                        GetCursorPos(&mut pt);

                        SetForegroundWindow(hwnd);

                        let command = TrackPopupMenu(
                            menu,
                            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            null(),
                        );

                        DestroyMenu(menu);

                        if command != 0 {

                            PostMessageW(hwnd, COMMAND, command as usize, 0);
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

pub struct Control {
    hwnd:   HWND,
    values: RefCell<Vec<String>>,
}

impl Control {
    pub fn text(&self, value: &str) {

        unsafe {

            SetWindowTextW(self.hwnd, wide(value).as_ptr());
        }
    }

    pub fn value(&self) -> String {

        unsafe {

            let length = GetWindowTextLengthW(self.hwnd);

            let mut data = vec![0u16; length as usize + 1];

            let n = GetWindowTextW(self.hwnd, data.as_mut_ptr(), length + 1);

            String::from_utf16_lossy(&data[..n as usize])
        }
    }

    pub fn checked(&self) -> bool {

        unsafe {

            SendMessageW(self.hwnd, BM_GETCHECK, 0, 0) == 1
        }
    }

    pub fn set_checked(&self, value: bool) {

        unsafe {

            SendMessageW(self.hwnd, BM_SETCHECK, usize::from(value), 0);
        }
    }

    pub fn index(&self) -> Option<usize> {

        let index = unsafe {

            SendMessageW(self.hwnd, CB_GETCURSEL, 0, 0)
        };

        usize::try_from(index).ok()
    }

    pub fn items(&self, values: &[String]) {

        let mut last = self.values.borrow_mut();

        if *last == values {

            return;
        }

        let index = self.index().unwrap_or_default().min(values.len().saturating_sub(1));

        unsafe {

            SendMessageW(self.hwnd, CB_RESETCONTENT, 0, 0);

            for item in values {

                SendMessageW(self.hwnd, CB_ADDSTRING, 0, wide(item).as_ptr() as isize);
            }

            if !values.is_empty() {

                SendMessageW(self.hwnd, CB_SETCURSEL, index, 0);
            }

            EnableWindow(self.hwnd, i32::from(!values.is_empty()));
        }

        *last = values.to_vec();
    }
}

struct Window {
    hwnd:         HWND,
    font:         HFONT,
    scale:        f64,
    icons:        Icons,
    status:       Status,
    notified:     Cell<bool>,
    notification: NOTIFYICONDATAW,
}

impl Drop for Window {
    fn drop(&mut self) {

        unsafe {

            Shell_NotifyIconW(NIM_DELETE, &self.notification);

            KillTimer(self.hwnd, 1);

            DestroyWindow(self.hwnd);

            DeleteObject(self.font);
        }
    }
}

impl Window {
    fn new(title: &str) -> Result<Self> {

        unsafe {

            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);

            let instance = GetModuleHandleW(null());

            let name = wide("DevRelayNode.Settings");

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

            let icon = icons.big[0];

            let small_icon = icons.small[0];

            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                hInstance: instance,
                lpszClassName: name.as_ptr(),
                lpfnWndProc: Some(window_proc),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hIcon: icon,
                hIconSm: small_icon,
                hbrBackground: (COLOR_BTNFACE + 1) as _,
                ..Default::default()
            };

            ensure!(RegisterClassExW(&class) != 0, io::Error::last_os_error());

            let scale = (dpi as f64 / 96.0)
                .min((GetSystemMetrics(SM_CYSCREEN) - 100) as f64 / 612.0)
                .min((GetSystemMetrics(SM_CXSCREEN) - 36) as f64 / 776.0)
                .max(0.65);

            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

            let mut rect = RECT {
                left:   0,
                top:    0,
                right:  (776.0 * scale) as i32,
                bottom: (612.0 * scale) as i32,
            };

            AdjustWindowRectExForDpi(&mut rect, style, 0, WS_EX_CONTROLPARENT, dpi);

            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                name.as_ptr(),
                wide(title).as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );

            ensure!(!hwnd.is_null(), io::Error::last_os_error());

            let font = CreateFontW(
                (-15.0 * scale).round() as i32,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                wide("Microsoft YaHei UI").as_ptr(),
            );

            let mut notification = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uCallbackMessage: TRAY,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                hIcon: small_icon,
                ..Default::default()
            };

            let tip = wide("DevRelay · 笔记本执行端");

            notification.szTip[..tip.len()].copy_from_slice(&tip);

            Ok(Self {
                hwnd,
                font,
                scale,
                icons,
                status: Status::Idle,
                notified: Cell::new(false),
                notification,
            })
        }
    }

    fn control(&self, class: &str, text: &str, style: u32, id: usize, rect: [i32; 4]) -> Result<Control> {

        let [x, y, w, h] = rect.map(|v| (v as f64 * self.scale).round() as i32);

        let ex = if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };

        unsafe {

            let hwnd = CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                style | WS_CHILD | WS_VISIBLE,
                x,
                y,
                w,
                h,
                self.hwnd,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            );

            ensure!(!hwnd.is_null(), io::Error::last_os_error());

            SendMessageW(hwnd, WM_SETFONT, self.font as usize, 1);

            Ok(Control {
                hwnd,
                values: RefCell::default(),
            })
        }
    }
}

pub struct Form {
    window:        Window,
    pub code:      Control,
    pub peers:     Control,
    pub projects:  Control,
    pub note:      Control,
    pub discovery: Control,
    pub port:      Control,
    pub startup:   Control,
    pub services:  Control,
    pub editor:    Control,
}

impl Form {
    pub fn new(title: &str, addresses: &str, identity: &str) -> Result<Self> {

        let window = Window::new(title)?;

        TASKBAR.store(
            unsafe {

                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr())
            },
            Ordering::Relaxed,
        );

        let label = |text: &str, x, y, w| window.control("STATIC", text, 0, 0, [x, y, w, 24]);

        let button = |text: &str, id, x, y, w| window.control("BUTTON", text, WS_TABSTOP, id, [x, y, w, 32]);

        let check =
            |text: &str, x, w| window.control("BUTTON", text, WS_TABSTOP | BS_AUTOCHECKBOX as u32, 0, [x, 84, w, 28]);

        let combo = |x, y, w| {

            window.control(
                "COMBOBOX",
                "",
                WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32 | CBS_HASSTRINGS as u32,
                0,
                [x, y, w, 225],
            )
        };

        let read_only = WS_TABSTOP | ES_READONLY as u32 | ES_AUTOHSCROLL as u32;

        label("监听地址", 18, 18, 92)?;

        window.control("EDIT", addresses, read_only, 0, [119, 14, 638, 28])?;

        label("SHA-256", 18, 53, 92)?;

        window.control("EDIT", identity, read_only, 0, [119, 49, 638, 28])?;

        label("监听端口", 18, 88, 92)?;

        let port = window.control("EDIT", "", WS_TABSTOP | ES_NUMBER as u32, 0, [119, 84, 85, 28])?;

        let discovery = check("允许局域网发现", 228, 185)?;

        let startup = check("登录时启动", 429, 164)?;

        button("查看日志", LOG, 641, 82, 116)?;

        label("配对", 18, 131, 90)?;

        let code = label("", 119, 131, 396)?;

        button("开始配对", INVITE, 516, 125, 116)?;

        button("关闭配对", CANCEL, 641, 125, 116)?;

        label(
            "配对即允许该控制端以当前 Windows 用户身份执行命令、访问文件和更新本程序。",
            119,
            164,
            638,
        )?;

        label("已配对设备", 18, 197, 96)?;

        let peers = combo(119, 193, 513)?;

        button("撤销授权", REVOKE, 641, 191, 116)?;

        label("活动项目", 18, 238, 95)?;

        let projects = combo(119, 234, 513)?;

        button("结束测试", STOP, 641, 232, 116)?;

        label("MCP 服务", 18, 279, 96)?;

        let services = combo(119, 275, 270)?;

        button("检查连接", TEST, 397, 273, 110)?;

        button("添加示例", TEMPLATE, 516, 273, 116)?;

        button("重新载入", RELOAD, 641, 273, 116)?;

        label(
            "按 TOML 格式编辑服务，每项以 [[mcp]] 开始。检查连接将使用已保存配置。",
            18,
            317,
            740,
        )?;

        let editor = window.control(
            "EDIT",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | WS_HSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_AUTOHSCROLL as u32
                | ES_WANTRETURN as u32,
            0,
            [18, 341, 739, 202],
        )?;

        unsafe {

            SendMessageW(editor.hwnd, EM_SETLIMITTEXT, 1024 * 1024, 0);
        }

        let note = window.control("STATIC", "关闭窗口后将在托盘继续运行。", 0, 0, [18, 557, 491, 48])?;

        button("保存设置", SAVE, 516, 558, 116)?;

        button("收起", HIDE, 641, 558, 116)?;

        Ok(Self {
            window,
            code,
            peers,
            projects,
            note,
            discovery,
            port,
            startup,
            services,
            editor,
        })
    }

    pub fn notify(&self) -> Result<()> {

        unsafe {

            ensure!(SetTimer(self.window.hwnd, 1, 1000, None) != 0, "无法创建托盘定时器");

            ensure!(
                Shell_NotifyIconW(NIM_ADD, &self.window.notification) != 0,
                "无法添加托盘图标。请在登录桌面启动或使用 --console"
            );
        }

        self.window.notified.set(true);

        Ok(())
    }

    pub fn set_status(&mut self, status: Status) {

        if self.window.status == status {

            return;
        }

        self.window.status = status;

        let index = status.index();

        let big = self.window.icons.big[index];

        let small = self.window.icons.small[index];

        self.window.notification.hIcon = small;

        unsafe {

            SendMessageW(self.window.hwnd, WM_SETICON, ICON_BIG as usize, big as isize);

            SendMessageW(self.window.hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);

            if self.window.notified.get() {

                Shell_NotifyIconW(NIM_MODIFY, &self.window.notification);
            }
        }
    }

    pub fn visible(&self) -> bool {

        unsafe {

            IsWindowVisible(self.window.hwnd) != 0
        }
    }

    pub fn show(&self, open: bool) {

        unsafe {

            ShowWindow(self.window.hwnd, if open { SW_RESTORE } else { SW_HIDE });

            if open {

                SetForegroundWindow(self.window.hwnd);
            }
        }
    }

    pub fn confirm(&self, text: &str) -> bool {

        unsafe {

            MessageBoxW(
                self.window.hwnd,
                wide(text).as_ptr(),
                wide("DevRelay Node").as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) == IDYES
        }
    }

    pub fn warn(&self, text: &str) {

        unsafe {

            MessageBoxW(
                self.window.hwnd,
                wide(text).as_ptr(),
                wide("DevRelay Node").as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
        }
    }

    pub fn next(&self) -> Result<Event> {

        unsafe {

            let mut msg = MSG::default();

            loop {

                let result = GetMessageW(&mut msg, null_mut(), 0, 0);

                ensure!(result >= 0, io::Error::last_os_error());

                if result == 0 {

                    return Ok(Event::Quit);
                }

                if msg.hwnd == self.window.hwnd {

                    if msg.message == WM_TIMER {

                        return Ok(Event::Tick);
                    }

                    if msg.message == COMMAND {

                        return Ok(Event::Command(msg.wParam));
                    }

                    if msg.message == READD {

                        self.notify()?;

                        continue;
                    }
                }

                if IsDialogMessageW(self.window.hwnd, &msg) == 0 {

                    TranslateMessage(&msg);

                    DispatchMessageW(&msg);
                }
            }
        }
    }
}
