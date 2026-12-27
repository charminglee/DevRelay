use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use relay_core::{config, storage};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]

pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub node:    Node,
    #[serde(default)]
    pub mcp:     Vec<Server>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]

pub struct Node {
    pub port:      u16,
    pub discovery: bool,
    pub autostart: bool,
}

impl Default for Node {
    fn default() -> Self {

        Self {
            port:      43170,
            discovery: true,
            autostart: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]

pub struct Server {
    pub name:      String,
    pub transport: String,
    pub command:   Option<PathBuf>,
    #[serde(default)]
    pub args:      Vec<String>,
    pub url:       Option<String>,
    pub scope:     Option<String>,
}

impl Config {
    pub fn load(home: &Path) -> Result<Self> {

        let file = home.join("config.toml");

        if !file.try_exists()? {

            let cfg = Self {
                version: 1,
                node:    Node::default(),
                mcp:     Vec::new(),
            };

            storage::write_bytes(&file, toml::to_string_pretty(&cfg)?.replace('\n', "\r\n").as_bytes())?;
        }

        let cfg: Self = config::parse(&file)?;

        cfg.validate()?;

        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {

        ensure!(self.version == 1 && self.node.port != 0, "需要 version=1 和有效端口");

        let mut names = HashSet::new();

        for s in &self.mcp {

            ensure!(!s.name.is_empty() && names.insert(s.name.as_str()), "服务名为空或重复");

            ensure!(
                matches!(s.scope.as_deref(), None | Some("project" | "device")),
                "无效的服务作用域 {}",
                s.name
            );

            match s.transport.as_str() {
                "stdio" => ensure!(
                    s.command.as_ref().is_some_and(|p| p.is_absolute()) && s.url.is_none(),
                    "stdio 需要绝对路径 {}",
                    s.name
                ),
                "streamable_http" | "sse" => {

                    let url = reqwest::Url::parse(s.url.as_deref().unwrap_or_default())?;

                    ensure!(
                        matches!(url.scheme(), "http" | "https")
                            && url.username().is_empty()
                            && url.password().is_none(),
                        "服务地址不合法"
                    );
                },
                _ => anyhow::bail!("不支持的 MCP 传输 {}", s.transport),
            }
        }

        Ok(())
    }

    pub fn save(&self, home: &Path) -> Result<()> {

        self.validate()?;

        let text = toml::to_string_pretty(self)?.replace('\n', "\r\n");

        storage::write_bytes(&home.join("config.toml"), text.as_bytes())
    }
}
