use std::io;
use std::ptr::{null, null_mut};

use anyhow::{Result, ensure};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::*;

use crate::wide;

pub fn set(enabled: bool) -> Result<()> {

    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");

    let name = wide("DevRelayNode");

    let command = wide(format!("\"{}\"", std::env::current_exe()?.display()));

    let mut entry = null_mut();

    let result = unsafe {

        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut entry,
            null_mut(),
        )
    };

    ensure!(result == ERROR_SUCCESS, io::Error::from_raw_os_error(result as i32));

    let code = unsafe {

        let result = if enabled {

            RegSetValueExW(
                entry,
                name.as_ptr(),
                0,
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        } else {

            RegDeleteValueW(entry, name.as_ptr())
        };

        RegCloseKey(entry);

        result
    };

    ensure!(
        code == ERROR_SUCCESS || (!enabled && code == ERROR_FILE_NOT_FOUND),
        io::Error::from_raw_os_error(code as i32)
    );

    Ok(())
}
