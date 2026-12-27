use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use relay_core::config::{safe_relative, under};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ,
    FILE_SHARE_WRITE,
    FileBasicInfo,
    GetFileInformationByHandle,
    GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
};

pub fn reparse(m: &fs::Metadata) -> bool {

    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub fn checked_name(p: &Path) -> Result<()> {

    ensure!(
        safe_relative(p) && p != Path::new("."),
        "不安全的相对路径 {}",
        p.display()
    );

    for component in p.iter() {

        let value = component.to_str().context("名称不是有效 Unicode")?;

        let name = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();

        ensure!(
            !matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                && !(name.len() == 4
                    && (name.starts_with("COM") || name.starts_with("LPT"))
                    && name.as_bytes()[3].is_ascii_digit()),
            "不允许设备路径 {}",
            p.display()
        );
    }

    Ok(())
}

pub fn check_target(path: &Path, state: &Path) -> Result<()> {

    ensure!(path.parent().is_some() && path.is_absolute(), "不能镜像盘根目录");

    for dir in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
    ] {

        if let Some(p) = std::env::var_os(dir) {

            let protected = Path::new(&p);

            ensure!(
                under(protected, path).is_none(),
                "目标包含系统目录或用户资料根 {}",
                path.display()
            );

            if matches!(dir, "SystemRoot" | "ProgramFiles" | "ProgramFiles(x86)") {

                ensure!(
                    under(path, protected).is_none(),
                    "禁止镜像系统安装目录 {}",
                    path.display()
                );
            }
        }
    }

    ensure!(
        under(path, state).is_none() && under(state, path).is_none(),
        "镜像目录与执行端状态目录重叠"
    );

    Ok(())
}

pub fn open_dir(path: &Path) -> Result<File> {

    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .with_context(|| format!("锁定目录 {}", path.display()))?;

    let m = f.metadata()?;

    ensure!(!reparse(&m) && m.is_dir(), "拒绝进入链接或非目录 {}", path.display());

    Ok(f)
}

// 按层持有不共享删除权的目录句柄，直到本次文件操作完成。
pub fn pin(path: &Path, create: bool) -> Result<Vec<File>> {

    ensure!(path.is_absolute(), "需要绝对路径");

    let dirs: Vec<_> = path.ancestors().collect();

    let mut guards = Vec::new();

    for dir in dirs.into_iter().rev().skip(1) {

        if create && !dir.try_exists()? {

            fs::create_dir(dir).with_context(|| format!("创建目录 {}", dir.display()))?;
        }

        guards.push(open_dir(dir)?);
    }

    Ok(guards)
}

fn information(file: &File) -> Result<BY_HANDLE_FILE_INFORMATION> {

    let mut info = BY_HANDLE_FILE_INFORMATION::default();

    if unsafe {

        GetFileInformationByHandle(file.as_raw_handle(), &mut info)
    } == 0
    {

        return Err(std::io::Error::last_os_error().into());
    }

    Ok(info)
}

fn identity(info: &BY_HANDLE_FILE_INFORMATION) -> (u32, u64) {

    (
        info.dwVolumeSerialNumber,
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    )
}

pub fn dir_id(dir: &File) -> Result<(u32, u64)> {

    Ok(identity(&information(dir)?))
}

// 无法确认 NTFS 时保留逐文件计算摘要的行为。
pub fn ntfs(dir: &File) -> bool {

    let mut name = [0u16; 32];

    let ok = unsafe {

        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };

    ok != 0 && name[..5].iter().copied().eq("NTFS\0".encode_utf16())
}

#[derive(PartialEq, Eq)]

pub struct Stamp {
    file_id: (u32, u64),
    created: i64,
    written: i64,
    changed: i64,
    size:    u64,
}

pub fn probe(path: &Path, indexed: bool) -> Result<(File, u64, Option<Stamp>)> {

    let file = open_file(path)?;

    let info = information(&file)?;

    ensure!(
        info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) == 0,
        "文件类型变化 {}",
        path.display()
    );

    let size = u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow);

    let file_id = identity(&info);

    let mut basic = FILE_BASIC_INFO::default();

    let known = indexed
        && file_id.1 != 0
        && unsafe {

            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
        };

    let stamp = (known && basic.ChangeTime > 0).then_some(Stamp {
        file_id,
        created: basic.CreationTime,
        written: basic.LastWriteTime,
        changed: basic.ChangeTime,
        size,
    });

    Ok((file, size, stamp))
}

pub fn present(path: &Path) -> Result<bool> {

    let dirs: Vec<_> = path.ancestors().collect();

    for dir in dirs.into_iter().rev().skip(1) {

        match fs::symlink_metadata(dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
            Ok(m) => ensure!(m.is_dir() && !reparse(&m), "目录为链接或类型异常 {}", dir.display()),
        }
    }

    Ok(true)
}

fn open_file(path: &Path) -> Result<File> {

    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .with_context(|| format!("读取 {}", path.display()))
}

pub fn plain_file(path: &Path) -> Result<File> {

    let file = open_file(path)?;

    let meta = file.metadata()?;

    ensure!(!reparse(&meta) && meta.is_file(), "文件类型变化 {}", path.display());

    Ok(file)
}

pub fn read_source(root: &Path, relative: &Path) -> Result<File> {

    checked_name(relative)?;

    let path = root.join(relative);

    let _pins = pin(path.parent().context("缺少文件父目录")?, false)?;

    plain_file(&path)
}

pub fn file_hash(mut file: File) -> Result<String> {

    Ok(blake3::Hasher::new()
        .update_reader(&mut file)?
        .finalize()
        .to_hex()
        .to_string())
}
