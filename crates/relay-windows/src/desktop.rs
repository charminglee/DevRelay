use std::io;
use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::StationsAndDesktops::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub use self::capture::{capture, record};

mod capture;

fn session(pid: u32) -> Result<u32> {
    let mut id = 0;

    ensure!(unsafe { ProcessIdToSessionId(pid, &mut id) } != 0, "不能识别登录会话");

    Ok(id)
}

fn desktop_name(handle: HDESK) -> Result<String> {
    let mut name = [0u16; 256];

    let mut len = 0;

    ensure!(
        unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                &mut len,
            )
        } != 0,
        "桌面不可查询"
    );

    Ok(String::from_utf16_lossy(&name).trim_end_matches('\0').into())
}

fn interactive() -> Result<()> {
    ensure!(
        session(std::process::id())? != 0,
        "当前为非交互会话，请在登录用户桌面启动 DevRelayNode"
    );

    let current = desktop_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })?;

    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };

    ensure!(!desktop.is_null(), "当前桌面锁定或权限不足");

    let input = desktop_name(desktop);

    unsafe {
        CloseDesktop(desktop);
    }

    ensure!(
        input? == current && current.eq_ignore_ascii_case("default"),
        "当前不是可见的用户桌面"
    );

    Ok(())
}

fn owner(hwnd: HWND) -> Result<(String, u32, String)> {
    let mut pid = 0;

    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };

    ensure!(
        tid != 0 && pid != 0 && pid != std::process::id(),
        "窗口已关闭或属于 DevRelayNode"
    );

    let sid = session(pid)?;

    ensure!(sid == session(std::process::id())?, "窗口不在当前登录会话");

    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };

    ensure!(!process.is_null(), "无法访问窗口进程");

    let mut created = FILETIME::default();

    let mut exited = FILETIME::default();

    let mut kernel = FILETIME::default();

    let mut user = FILETIME::default();

    let mut path = [0u16; 1024];

    let mut size = path.len() as u32;

    let valid = unsafe {
        let valid = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);

        if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) == 0 {
            size = 0;
        }

        CloseHandle(process);

        valid
    };

    ensure!(valid != 0, "窗口进程信息失效");

    let name = Path::new(&String::from_utf16_lossy(&path[..size as usize]))
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let mut class = [0u16; 256];

    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), 256) };

    ensure!(len > 0, "窗口已关闭");

    let id = format!(
        "{:x}-{sid}-{pid}-{tid}-{:08x}{:08x}-{}",
        hwnd as usize,
        created.dwHighDateTime,
        created.dwLowDateTime,
        String::from_utf16_lossy(&class[..len as usize])
    );

    Ok((id, pid, name))
}

fn window(hwnd: HWND) -> Result<(Value, RECT)> {
    let mut rect = RECT::default();

    let mut cloaked = 0u32;

    unsafe {
        ensure!(
            IsWindowVisible(hwnd) != 0 && GetWindowRect(hwnd, &mut rect) != 0,
            "窗口不可见"
        );

        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, std::ptr::from_mut(&mut cloaked).cast(), 4);
    }

    ensure!(
        cloaked == 0 && rect.right > rect.left && rect.bottom > rect.top,
        "窗口不可见"
    );

    let (id, pid, process) = owner(hwnd)?;

    let mut title = [0u16; 1024];

    let count = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), 1024) };

    let title = String::from_utf16_lossy(&title[..count.max(0) as usize]);

    let data = json!({"window_id":id,"title":title,"pid":pid,"process":process,
        "left":rect.left,"top":rect.top,"width":rect.right-rect.left,"height":rect.bottom-rect.top,
        "minimized":unsafe{IsIconic(hwnd)!=0},"responsive":unsafe{IsHungAppWindow(hwnd)==0}});

    Ok((data, rect))
}

unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> i32 {
    if let Ok((entry, _)) = window(hwnd) {
        unsafe {
            (*(data as *mut Vec<Value>)).push(entry);
        }
    }

    1
}

struct Display {
    handle:  HMONITOR,
    id:      String,
    rect:    RECT,
    primary: bool,
}

unsafe extern "system" fn collect_display(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
    let mut m = MONITORINFOEXW::default();

    m.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    if unsafe { GetMonitorInfoW(h, &mut m.monitorInfo) } != 0 {
        let d = Display {
            handle:  h,
            id:      String::from_utf16_lossy(&m.szDevice).trim_end_matches('\0').into(),
            rect:    m.monitorInfo.rcMonitor,
            primary: m.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        };

        unsafe {
            (*(data as *mut Vec<Display>)).push(d);
        }
    }

    1
}

fn displays() -> Result<Vec<Display>> {
    let mut list = Vec::new();

    ensure!(
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(collect_display),
                std::ptr::from_mut(&mut list) as isize,
            )
        } != 0,
        io::Error::last_os_error()
    );

    Ok(list)
}

pub fn list() -> Result<(Vec<Value>, Vec<Value>)> {
    interactive()?;

    let mut list = Vec::new();

    let old = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let result = unsafe { EnumWindows(Some(collect_window), std::ptr::from_mut(&mut list) as isize) };

    let screens = displays();

    unsafe {
        SetThreadDpiAwarenessContext(old);
    }

    ensure!(result != 0, "枚举窗口失败");

    let screens = screens?
        .into_iter()
        .map(|d| {
            json!({"display_id":d.id,"primary":d.primary,
        "width":d.rect.right-d.rect.left,"height":d.rect.bottom-d.rect.top})
        })
        .collect();

    Ok((list, screens))
}

fn lookup(id: &str) -> Result<(HWND, Value, RECT)> {
    let raw = id.split('-').next().context("无效窗口标识")?;

    let hwnd = usize::from_str_radix(raw, 16)? as HWND;

    let old = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = window(hwnd);
    unsafe {
        SetThreadDpiAwarenessContext(old);
    }
    let (v, rect) = result?;

    ensure!(v["window_id"] == id, "窗口标识已过期，请重新列出窗口");

    Ok((hwnd, v, rect))
}

pub fn info(id: &str) -> Result<Value> {
    interactive()?;
    Ok(lookup(id)?.1)
}

fn check_size(w: i32, h: i32) -> Result<()> {
    ensure!(
        w > 0 && h > 0 && i64::from(w) * i64::from(h) <= 24_000_000,
        "捕获尺寸异常或超过 2400 万像素"
    );

    Ok(())
}

fn capture_target(id: &str) -> Result<(HWND, Value)> {
    let (hwnd, meta, rect) = lookup(id)?;

    ensure!(
        meta["minimized"] == false && meta["responsive"] == true,
        "窗口已最小化或未响应"
    );

    let mut affinity = 0;

    unsafe {
        GetWindowDisplayAffinity(hwnd, &mut affinity);
    }

    ensure!(affinity == 0, "窗口禁止捕获");

    check_size(rect.right - rect.left, rect.bottom - rect.top)?;

    Ok((hwnd, meta))
}

#[cfg(test)]
#[path = "tests/desktop.rs"]
mod tests;
