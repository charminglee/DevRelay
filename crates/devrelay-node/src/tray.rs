mod controls;
#[cfg(test)]
#[path = "tests/tray.rs"]
mod tests;

use std::net::SocketAddr;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
pub use controls::report_error;
use controls::{Event, Form, Status};
use relay_core::VERSION;
use relay_windows::startup;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::bridge;
use crate::config::{Config, Server};
use crate::service::Node;
use crate::session::Session;

const SHOW: usize = 101;

const EXIT: usize = 102;

const INVITE: usize = 103;

const CANCEL: usize = 104;

const REVOKE: usize = 105;

const STOP: usize = 106;

const SAVE: usize = 107;

const TEST: usize = 108;

const LOG: usize = 109;

const RELOAD: usize = 110;

const TEMPLATE: usize = 111;

const HIDE: usize = 112;

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]

struct Registry {
    mcp: Vec<Server>,
}

struct Panel<'a> {
    view:     Form,
    node:     &'a Arc<Node>,
    settings: Config,
    peers:    Vec<String>,
    projects: Vec<Arc<Session>>,
    runtime:  Handle,
    events:   mpsc::Sender<String>,
}

impl Panel<'_> {
    fn populate(&mut self) -> Result<()> {

        let node = &self.settings.node;

        self.view.port.text(&node.port.to_string());

        self.view.discovery.set_checked(node.discovery);

        self.view.startup.set_checked(node.autostart);

        let registry = Registry {
            mcp: self.settings.mcp.clone(),
        };

        let text = if registry.mcp.is_empty() {

            String::new()
        } else {

            toml::to_string_pretty(&registry)?.replace('\n', "\r\n")
        };

        self.view.editor.text(&text);

        self.view
            .services
            .items(&registry.mcp.into_iter().map(|s| s.name).collect::<Vec<_>>());

        Ok(())
    }

    fn status_for(active: bool, pairing: bool) -> Status {

        if active {

            Status::Active
        } else if pairing {

            Status::Pairing
        } else {

            Status::Idle
        }
    }

    fn sync_status(&mut self) {

        let active = self.node.sessions().into_iter().any(|s| s.active());

        let pairing = !active && self.node.access.lock().unwrap().invitation().is_some();

        self.view.set_status(Self::status_for(active, pairing));
    }

    fn refresh(&mut self) {

        let access = self.node.access.lock().unwrap();

        let invitation = access.invitation();

        let pairing = invitation.is_some();

        let code = invitation.map_or_else(
            || "配对已关闭".into(),
            |(code, left, attempts)| format!("配对码  {code}     剩余 {left} 秒  ·  最多 {attempts} 次尝试"),
        );

        self.view.code.text(&code);

        let peers = access.peers();

        drop(access);

        if peers != self.peers {

            self.view.peers.items(&peers);

            self.peers = peers;
        }

        let projects: Vec<_> = self.node.sessions().into_iter().filter(|s| s.active()).collect();

        let labels = projects
            .iter()
            .map(|s| {

                let status = s.status();

                let phase = if status["disconnected"] == true {

                    "失联"
                } else {

                    status["state"].as_str().unwrap_or("unknown")
                };

                format!(
                    "[{phase}] {}  ·  #{}",
                    s.project.test.remote_workdir.display(),
                    status["batch"]
                )
            })
            .collect::<Vec<_>>();

        self.view.projects.items(&labels);

        self.projects = projects;

        self.view
            .set_status(Self::status_for(!self.projects.is_empty(), pairing));
    }

    fn save(&mut self) -> Result<()> {

        let mut config = self.settings.clone();

        config.node.port = self
            .view
            .port
            .value()
            .trim()
            .parse()
            .context("端口必须是 1 至 65535 的整数")?;

        config.node.discovery = self.view.discovery.checked();

        config.node.autostart = self.view.startup.checked();

        let registry: Registry = toml::from_str(&self.view.editor.value()).context("MCP 配置解析失败")?;

        config.mcp = registry.mcp;

        config.validate()?;

        let old = &self.settings.node;

        let restart = config.node.port != old.port || config.node.discovery != old.discovery;

        let startup_changed = config.node.autostart != old.autostart;

        if startup_changed {

            startup::set(config.node.autostart)?;
        }

        if let Err(e) = config.save(&self.node.home) {

            if startup_changed {

                startup::set(old.autostart)?;
            }

            return Err(e);
        }

        self.settings = config;

        self.populate()?;

        self.view.note.text(
            if restart {

                "已保存。监听端口和发现选项将在重新启动执行端后生效。"
            } else {

                "设置已保存。下次访问服务时使用新配置。"
            },
        );

        Ok(())
    }

    fn command(&mut self, id: usize) -> Result<bool> {

        match id {
            SHOW => {

                self.refresh();

                self.view.show(true);
            },
            HIDE => self.view.show(false),
            EXIT => {

                if self.projects.is_empty() || self.view.confirm("退出将结束所有活动测试并运行清理脚本。确定继续吗？")
                {

                    return Ok(false);
                }
            },
            INVITE => {

                self.node.access.lock().unwrap().open()?;

                self.refresh();

                self.view.show(true);
            },
            CANCEL => {

                self.node.access.lock().unwrap().close();

                self.refresh();
            },
            REVOKE => {

                let peer = self
                    .view
                    .peers
                    .index()
                    .and_then(|i| self.peers.get(i))
                    .context("请选择已配对的控制端")?
                    .clone();

                if self
                    .view
                    .confirm(&format!("撤销此控制端，并结束它的远程项目？\r\n{peer}"))
                {

                    let node = self.node.clone();

                    let events = self.events.clone();

                    self.runtime.spawn(async move {

                        let message = match node.revoke(&peer).await {
                            Ok(()) => "控制端已撤销。".into(),
                            Err(e) => e.to_string(),
                        };

                        let _ = events.send(message);
                    });
                }
            },
            STOP => {

                let session = self
                    .view
                    .projects
                    .index()
                    .and_then(|i| self.projects.get(i))
                    .context("请选择运行中的项目")?
                    .clone();

                if self.view.confirm(&format!(
                    "结束测试并执行清理脚本？\r\n{}",
                    session.project.test.remote_workdir.display()
                )) {

                    let node = self.node.clone();

                    let events = self.events.clone();

                    self.runtime.spawn(async move {

                        let message = match session.end(&node, "tray").await {
                            Ok(v) => format!("测试状态 {}", v["state"]),
                            Err(e) => e.to_string(),
                        };

                        let _ = events.send(message);
                    });
                }
            },
            LOG => {

                let log = self.node.home.join("operations.log");

                let editor = std::path::PathBuf::from(std::env::var_os("SystemRoot").context("缺少 SystemRoot")?)
                    .join("System32/notepad.exe");

                std::process::Command::new(editor).arg(log).spawn()?;
            },
            RELOAD => {

                self.settings = Config::load(&self.node.home)?;

                self.populate()?;

                self.view.note.text("已重新载入磁盘上的配置。");
            },
            SAVE => self.save()?,
            TEMPLATE => {

                let mut value = self.view.editor.value();

                if !value.trim().is_empty() {

                    value.push_str("\r\n");
                }

                value.push_str("[[mcp]]\r\nname = 'mcdk'\r\ntransport = 'stdio'\r\nscope = 'project'\r\ncommand = 'C:/Tools/mcdk_stdio_bridge.exe'\r\n\r\n[[mcp]]\r\nname = 'ugcaskq'\r\ntransport = 'streamable_http'\r\nscope = 'device'\r\nurl = 'http://127.0.0.1:12463/mcp'\r\n");

                self.view.editor.text(&value);

                self.view.note.text("已添加示例。请核对实际程序路径和端口，再保存。");
            },
            TEST => {

                let index = self.view.services.index().context("请先保存并选择服务")?;

                let server = self.settings.mcp.get(index).context("请重新载入服务配置")?.clone();

                let dir = self
                    .view
                    .projects
                    .index()
                    .and_then(|idx| self.projects.get(idx))
                    .map(|s| s.project.test.remote_workdir.clone())
                    .unwrap_or_else(|| self.node.home.clone());

                ensure!(dir.is_dir(), "工作目录不可用");

                self.view.note.text("正在连接已保存的服务并查询工具…");

                let events = self.events.clone();

                self.runtime.spawn(async move {

                    let result = tokio::time::timeout(Duration::from_secs(36), bridge::probe(&server, &dir)).await;

                    let message = match result {
                        Ok(Ok(count)) => format!("{} 连接成功，提供 {count} 个工具。", server.name),
                        Ok(Err(e)) => e.to_string(),
                        Err(_) => "连接检查超时。".into(),
                    };

                    let _ = events.send(message);
                });
            },
            _ => {},
        }

        Ok(true)
    }
}

fn addresses(bound: SocketAddr) -> String {

    if bound.ip().is_unspecified()
        && let Ok(entries) = if_addrs::get_if_addrs()
    {

        let values = entries
            .iter()
            .filter_map(|iface| {
                if let std::net::IpAddr::V4(ip) = iface.ip()
                    && !ip.is_loopback()
                    && !ip.is_link_local()
                {

                    Some(format!("{ip}:{}", bound.port()))
                } else {

                    None
                }
            })
            .collect::<Vec<_>>();

        if !values.is_empty() {

            return values.join("    ");
        }
    }

    bound.to_string()
}

pub fn run(node: &Arc<Node>, address: SocketAddr, runtime: Handle) -> Result<()> {

    let (tx, rx) = mpsc::channel();

    let mut panel = Panel {
        view: Form::new(&format!("DevRelay Node    {VERSION}"), &addresses(address), &node.id)?,
        node,
        settings: Config::load(&node.home)?,
        peers: Vec::new(),
        projects: Vec::new(),
        runtime,
        events: tx,
    };

    panel.populate()?;

    panel.refresh();

    panel.view.notify()?;

    if panel.peers.is_empty() {

        panel.view.show(true);
    }

    while !node.shutdown.is_cancelled() {

        match panel.view.next()? {
            Event::Command(id) => match panel.command(id) {
                Ok(false) => break,
                Ok(true) => {},
                Err(e) => panel.view.warn(&format!("{e:#}")),
            },
            Event::Tick => {

                for message in rx.try_iter() {

                    panel.view.note.text(&message);
                }

                if panel.view.visible() {

                    panel.refresh();
                } else {

                    panel.sync_status();
                }
            },
            Event::Quit => break,
        }
    }

    Ok(())
}
