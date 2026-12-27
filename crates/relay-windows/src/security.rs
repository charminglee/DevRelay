use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};

use anyhow::{Result, ensure};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW,
    SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN,
    CryptProtectData,
    CryptUnprotectData,
};
use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::wide;

pub fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>> {

    ensure!(!input.is_empty(), "空的身份数据");

    let src = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into()?,
        pbData: input.as_ptr().cast_mut(),
    };

    let mut out = CRYPT_INTEGER_BLOB::default();

    // DPAPI 按当前用户加解密，返回的缓冲区由 LocalFree 释放。
    unsafe {

        let ok = if protect {

            CryptProtectData(
                &src,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {

            CryptUnprotectData(
                &src,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };

        if ok == 0 {

            return Err(io::Error::last_os_error().into());
        }

        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();

        LocalFree(out.pbData.cast());

        Ok(result)
    }
}

pub fn current_sid() -> Result<String> {

    unsafe {

        let mut token = null_mut();

        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {

            return Err(io::Error::last_os_error().into());
        }

        let mut buf = [0usize; 128];

        let mut size = 0;

        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut size,
        );

        let error = io::Error::last_os_error();

        CloseHandle(token);

        if ok == 0 {

            return Err(error.into());
        }

        let user = &*buf.as_ptr().cast::<TOKEN_USER>();

        let mut sid = null_mut();

        if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {

            return Err(io::Error::last_os_error().into());
        }

        let mut length = 0;

        while *sid.add(length) != 0 {

            length += 1;
        }

        let value = String::from_utf16(std::slice::from_raw_parts(sid, length));

        LocalFree(sid.cast());

        Ok(value?)
    }
}

pub fn with_user_acl<T>(sid: &str, create: impl FnOnce(*mut c_void) -> io::Result<T>) -> Result<T> {

    let sddl = wide(format!("D:P(A;;GA;;;{sid})"));

    let mut desc = null_mut();

    unsafe {

        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut desc, null_mut())
            == 0
        {

            return Err(io::Error::last_os_error().into());
        }

        let mut sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: desc,
            bInheritHandle: 0,
        };

        let result = create((&raw mut sa).cast());

        LocalFree(desc);

        Ok(result?)
    }
}
