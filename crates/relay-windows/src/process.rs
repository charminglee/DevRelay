use std::io;
use std::ptr::null;

use anyhow::Result;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};

use crate::wide;

pub fn start_daemon() -> Result<()> {

    let path = std::env::current_exe()?;

    let exe = wide(&path);

    let mut args = wide(format!("\"{}\" daemon", path.display()));

    let start = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };

    let mut out = PROCESS_INFORMATION::default();

    // 不能继承前端打开的任意可继承句柄，否则 pwsh 捕获输出时无法收到 EOF。
    unsafe {

        if CreateProcessW(
            exe.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &start,
            &mut out,
        ) == 0
        {

            return Err(io::Error::last_os_error().into());
        }

        CloseHandle(out.hThread);

        CloseHandle(out.hProcess);
    }

    Ok(())
}
