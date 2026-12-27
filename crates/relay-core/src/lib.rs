pub mod config;
pub mod error;
pub mod storage;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const PROTOCOL_MAJOR: u32 = 1;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn new_id() -> String {

    Uuid::new_v4().simple().to_string()
}

pub fn now() -> u64 {

    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn home(node: bool) -> Result<PathBuf> {

    let key = if node { "DEVRELAY_NODE_HOME" } else { "DEVRELAY_HOME" };

    let path = match std::env::var_os(key) {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA")?)
            .join(if node { "DevRelayNode" } else { "DevRelay" }),
    };

    ensure!(path.is_absolute(), "配置目录必须为绝对路径");

    std::fs::create_dir_all(&path)?;

    Ok(path)
}

#[derive(Clone, Debug, Serialize, Deserialize)]

pub struct Request {
    pub id:     String,
    pub op:     String,
    #[serde(default)]
    pub root:   String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub epoch:  String,
    #[serde(default)]
    pub batch:  u64,
    #[serde(default)]
    pub args:   Value,
}

impl Request {
    pub fn new(op: &str, args: Value) -> Self {

        Self {
            id: new_id(),
            op: op.into(),
            root: String::new(),
            device: String::new(),
            epoch: String::new(),
            batch: 0,
            args,
        }
    }

    pub fn arg(&self, key: &str) -> Result<&str> {

        self.args
            .get(key)
            .and_then(Value::as_str)
            .with_context(|| format!("缺少字符串参数 {key}"))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]

pub struct Run {
    pub program:   String,
    #[serde(default)]
    pub args:      Vec<String>,
    pub timeout_s: Option<u64>,
    pub map_paths: Option<bool>,
}

impl Run {
    pub fn validate(&self) -> Result<()> {

        ensure!(!self.program.trim().is_empty(), "程序名不能为空");

        ensure!(
            !self.program.contains('\0') && self.args.iter().all(|arg| !arg.contains('\0')),
            "参数包含空字节"
        );

        if let Some(t) = self.timeout_s {

            ensure!((1..=u32::MAX as u64).contains(&t), "超时必须为正整数秒");
        }

        Ok(())
    }
}
