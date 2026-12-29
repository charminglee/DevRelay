use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use relay_core::PROTOCOL_MAJOR;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::identity::fingerprint;

#[cfg(test)]
#[path = "tests/update.rs"]
mod tests;

pub const NAME: &str = "DevRelayNode.exe";

pub const MANIFEST: &str = "DevRelayNode.json";

pub const MAX_NODE: usize = 128 * 1024 * 1024;

pub const MAINTENANCE: u32 = 1;

const NODE_MARKER: &str = "DevRelayNode/win-x64/v1/";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]

pub struct Manifest {
    pub product:     String,
    pub version:     String,
    pub target:      String,
    pub protocol:    u32,
    pub maintenance: u32,
    pub bytes:       usize,
    pub sha256:      String,
}

impl Manifest {
    pub fn from_executable(bytes: &[u8]) -> Result<Self> {
        let mut versions = bytes
            .windows(NODE_MARKER.len())
            .enumerate()
            .filter_map(|(offset, prefix)| {
                if prefix != NODE_MARKER.as_bytes() {
                    return None;
                }

                let rest = &bytes[offset + prefix.len()..];

                let end = rest.iter().position(|&b| b == b'/')?;

                let version = std::str::from_utf8(&rest[..end]).ok()?;

                semver::Version::parse(version).ok()
            });

        let version = versions.next().context("找不到有效的执行端版本标记")?;

        ensure!(versions.all(|other| other == version), "执行端版本标记冲突");

        Ok(Self {
            product:     "DevRelayNode".into(),
            version:     version.to_string(),
            target:      "windows-x86_64".into(),
            protocol:    PROTOCOL_MAJOR,
            maintenance: MAINTENANCE,
            bytes:       bytes.len(),
            sha256:      fingerprint(bytes),
        })
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.product == "DevRelayNode" && self.target == "windows-x86_64",
            "更新包不是 Windows x64 执行端"
        );

        ensure!(
            self.protocol == PROTOCOL_MAJOR && self.maintenance == MAINTENANCE,
            "不兼容的协议或维护版本"
        );

        ensure!((1024..=MAX_NODE).contains(&self.bytes), "程序大小超出范围");

        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "无效校验摘要"
        );

        semver::Version::parse(&self.version)?;

        Ok(())
    }

    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        self.validate()?;

        ensure!(
            bytes.len() == self.bytes && self.sha256.eq_ignore_ascii_case(&fingerprint(bytes)),
            "更新包大小或 SHA-256 不符"
        );

        ensure!(bytes.starts_with(b"MZ"), "文件不是 Windows 程序");

        let offset = u32::from_le_bytes(bytes[60..64].try_into()?) as usize;

        ensure!(bytes.get(offset..offset + 6) == Some(b"PE\0\0\x64\x86"), "程序架构不符");

        let marker = format!("{NODE_MARKER}{}/", self.version);

        ensure!(
            bytes.windows(marker.len()).any(|s| s == marker.as_bytes()),
            "执行端版本标记不符"
        );

        Ok(())
    }
}

pub fn read_limited(input: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();

    input.take(limit as u64 + 1).read_to_end(&mut data)?;

    ensure!(data.len() <= limit, "输入超过上限 {limit} 字节");

    Ok(data)
}

pub fn file_hash(path: &Path) -> Result<String> {
    use ring::digest::{Context, SHA256};

    let mut f = std::fs::File::open(path)?;

    let mut hasher = Context::new(&SHA256);

    let mut chunk = vec![0; crate::CHUNK];

    loop {
        let n = f.read(&mut chunk)?;

        if n == 0 {
            break;
        }

        hasher.update(&chunk[..n]);
    }

    Ok(hasher.finish().as_ref().iter().map(|b| format!("{b:02X}")).collect())
}

pub fn capabilities() -> Value {
    json!({"major":PROTOCOL_MAJOR,"minor":1,"maintenance":MAINTENANCE,"max_frame":crate::MAX_FRAME,
        "target":"windows-x86_64","capabilities":["session","run","mirror","mcp","files","file_transfer","desktop","recording","update"]})
}
