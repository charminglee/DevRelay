use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::new_id;

pub fn read<T: DeserializeOwned>(p: &Path) -> Result<T> {

    let bytes = fs::read(p).with_context(|| format!("读取 {}", p.display()))?;

    serde_json::from_slice(&bytes).with_context(|| format!("解析 {}", p.display()))
}

pub fn read_or_default<T: DeserializeOwned+Default>(p: &Path) -> Result<T> {

    if !p.try_exists()? {

        return Ok(T::default());
    }

    read(p)
}

pub fn write(p: &Path, value: &impl Serialize) -> Result<()> {

    let data = serde_json::to_vec(value)?;

    write_bytes(p, &data)
}

pub fn write_bytes(p: &Path, data: &[u8]) -> Result<()> {

    let temp = p.with_extension(format!("{}.new", new_id()));

    let mut f = File::create_new(&temp)?;

    let result = (|| {

        f.write_all(data)?;

        f.sync_all()?;

        drop(f);

        fs::rename(&temp, p)
    })();

    if result.is_err() {

        let _ = fs::remove_file(&temp);
    }

    result.with_context(|| format!("保存 {}", p.display()))
}

pub fn lock(p: &Path) -> Result<File> {

    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(p)?;

    file.try_lock()
        .with_context(|| format!("已有进程使用 {}", p.display()))?;

    Ok(file)
}

pub fn audit(home: &Path, message: &str) -> Result<()> {

    let path = home.join("operations.log");

    if path.metadata().is_ok_and(|m| m.len() > 4 * 1024 * 1024) {

        match fs::rename(&path, home.join("operations.log.1")) {
            Ok(()) => {},
            Err(e) if e.kind() == ErrorKind::NotFound => {},
            Err(e) => return Err(e.into()),
        }
    }

    let mut f = OpenOptions::new().append(true).create(true).open(&path)?;

    write!(f, "{} {}\r\n", crate::now(), message.replace(['\n', '\r'], " "))?;

    Ok(())
}
