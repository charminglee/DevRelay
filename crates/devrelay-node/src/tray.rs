mod canvas;
mod controls;
#[cfg(test)]
#[path = "tests/tray.rs"]
mod tests;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
pub use controls::report_error;
use controls::{CopyKind, DraftCard, Event, Form, Hit, McpCard, ProbeStatus, SessionCard, Status, Tab, ViewModel};
use relay_core::VERSION;
use relay_windows::startup;
use tokio::runtime::Handle;

use crate::bridge;
use crate::config::{Config, Server};
use crate::service::Node;
use crate::session::Session;

enum AsyncEvent {
    Alert(String),
    Refresh,
    Probe {
        name:   String,
        result: Result<usize, String>,
    },
}

struct Draft {
    is_new:       bool,
    index:        Option<usize>,
    name:         String,
    scope:        String,
    transport:    String,
    command_line: String,
    url:          String,
    scope_open:   bool,
    error:        Option<String>,
}

fn quote_arg(token: &str) -> String {

    if !token.is_empty() && !token.chars().any(|c| c.is_whitespace() || c == '"') {

        return token.to_owned();
    }

    let mut out = String::with_capacity(token.len() + 2);

    out.push('"');

    let mut slashes = 0usize;

    for ch in token.chars() {

        if ch == '\\' {

            slashes += 1;
        } else if ch == '"' {

            for _ in 0..(slashes * 2 + 1) {

                out.push('\\');
            }

            out.push('"');

            slashes = 0;
        } else {

            for _ in 0..slashes {

                out.push('\\');
            }

            slashes = 0;

            out.push(ch);
        }
    }

    for _ in 0..(slashes * 2) {

        out.push('\\');
    }

    out.push('"');

    out
}

fn format_command_line(command: &Path, args: &[String]) -> String {

    let mut parts = Vec::with_capacity(1 + args.len());

    parts.push(quote_arg(&command.to_string_lossy()));

    for arg in args {

        parts.push(quote_arg(arg));
    }

    parts.join(" ")
}

fn parse_command_line(input: &str) -> Result<(PathBuf, Vec<String>)> {

    let trimmed = input.trim();

    ensure!(!trimmed.is_empty(), "命令不能为空");

    let mut tokens = Vec::new();

    let mut cur = String::new();

    let mut has_token = false;

    let mut in_quotes = false;

    let mut slashes = 0usize;

    for ch in trimmed.chars() {

        if ch == '\\' {

            slashes += 1;

            has_token = true;

            continue;
        }

        if ch == '"' {

            for _ in 0..(slashes / 2) {

                cur.push('\\');
            }

            if slashes.is_multiple_of(2) {

                in_quotes = !in_quotes;

                has_token = true;
            } else {

                cur.push('"');

                has_token = true;
            }

            slashes = 0;

            continue;
        }

        if slashes > 0 {

            for _ in 0..slashes {

                cur.push('\\');
            }

            slashes = 0;
        }

        if ch.is_whitespace() && !in_quotes {

            if has_token {

                tokens.push(std::mem::take(&mut cur));

                has_token = false;
            }
        } else {

            cur.push(ch);

            has_token = true;
        }
    }

    ensure!(!in_quotes, "命令中的双引号未闭合");

    if slashes > 0 {

        for _ in 0..slashes {

            cur.push('\\');
        }
    }

    if has_token {

        tokens.push(cur);
    }

    let mut iter = tokens.into_iter();

    let exe = PathBuf::from(iter.next().context("命令不能为空")?);

    ensure!(exe.is_absolute(), "命令需要填写程序绝对路径");

    Ok((exe, iter.collect()))
}

fn server_summary(server: &Server) -> String {

    if server.transport == "stdio" {

        server
            .command
            .as_deref()
            .map(|cmd| format_command_line(cmd, &server.args))
            .unwrap_or_default()
    } else {

        server.url.clone().unwrap_or_default()
    }
}

struct Panel<'a> {
    view:         Form,
    node:         &'a Arc<Node>,
    settings:     Config,
    tab:          Tab,
    display_addr: String,
    copy_addr:    String,
    peers:        Vec<(String, String)>,
    projects:     Vec<Arc<Session>>,
    probes:       BTreeMap<String, ProbeStatus>,
    draft:        Option<Draft>,
    copied:       Option<(CopyKind, Instant)>,
    runtime:      Handle,
    events:       mpsc::Sender<AsyncEvent>,
}

impl Panel<'_> {
    fn populate(&mut self) {

        self.view.port.set_text(&self.settings.node.port.to_string());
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

    fn sync_draft_inputs(&mut self) {

        let Some(d) = self.draft.as_mut() else {

            return;
        };

        d.name = self.view.mcp_name.value();

        if d.transport == "stdio" {

            d.command_line = self.view.mcp_cmd.value();
        } else {

            d.url = self.view.mcp_cmd.value();
        }
    }

    fn load_draft_inputs(&self) {

        let Some(d) = &self.draft else {

            return;
        };

        self.view.mcp_name.set_text(&d.name);

        let target = if d.transport == "stdio" {

            d.command_line.as_str()
        } else {

            d.url.as_str()
        };

        self.view.mcp_cmd.set_text(target);
    }

    fn refresh(&mut self) {

        if let Some((_, until)) = self.copied
            && Instant::now() >= until
        {

            self.copied = None;
        }

        let (invitation, peers) = {

            let access = self.node.access.lock().unwrap();

            let inv = access
                .invitation()
                .map(|(code, left, attempts)| (code.to_owned(), left, attempts));

            (inv, access.peers())
        };

        self.peers = peers;

        let projects: Vec<_> = self.node.sessions().into_iter().filter(|s| s.active()).collect();

        let session_cards: Vec<SessionCard> = projects
            .iter()
            .map(|s| {

                let st = s.status();

                let phase = if st["disconnected"] == true {

                    "失联".to_owned()
                } else {

                    st["state"].as_str().unwrap_or("unknown").to_owned()
                };

                let peer_label = self
                    .peers
                    .iter()
                    .find(|(id, _)| id == &s.peer)
                    .and_then(|(_, name)| (!name.is_empty()).then(|| name.clone()))
                    .unwrap_or_else(|| {
                        if s.peer.len() >= 12 {

                            s.peer[..12].to_owned()
                        } else {

                            s.peer.clone()
                        }
                    });

                SessionCard {
                    batch:   st["batch"].to_string(),
                    state:   phase,
                    workdir: s.project.test.remote_workdir.display().to_string(),
                    peer:    peer_label,
                }
            })
            .collect();

        self.projects = projects;

        let status = Self::status_for(!self.projects.is_empty(), invitation.is_some());

        self.view.set_status(status);

        let mcp_cards: Vec<McpCard> = self
            .settings
            .mcp
            .iter()
            .map(|s| {

                let probe = match self.probes.get(&s.name) {
                    Some(ProbeStatus::Testing) => ProbeStatus::Testing,
                    Some(ProbeStatus::Ok(n)) => ProbeStatus::Ok(*n),
                    Some(ProbeStatus::Err(e)) => ProbeStatus::Err(e.clone()),
                    _ => ProbeStatus::Idle,
                };

                McpCard {
                    name: s.name.clone(),
                    transport: s.transport.clone(),
                    scope: s.scope.as_deref().unwrap_or("project").to_owned(),
                    summary: server_summary(s),
                    probe,
                }
            })
            .collect();

        let draft_card = self.draft.as_ref().map(|d| DraftCard {
            is_new:     d.is_new,
            index:      d.index,
            scope:      &d.scope,
            transport:  &d.transport,
            scope_open: d.scope_open,
            error:      d.error.as_deref(),
        });

        let inv_ref = invitation
            .as_ref()
            .map(|(code, left, attempts)| (code.as_str(), *left, *attempts));

        let vm = ViewModel {
            version: VERSION,
            tab: self.tab,
            status,
            address: &self.display_addr,
            fingerprint: &self.node.id,
            copied: self.copied.map(|(k, _)| k),
            sessions: &session_cards,
            peers: &self.peers,
            invitation: inv_ref,
            mcps: &mcp_cards,
            draft: draft_card,
            saved_port: self.settings.node.port,
            discovery: self.settings.node.discovery,
            autostart: self.settings.node.autostart,
        };

        self.view.render(&vm);
    }

    fn start_new_mcp(&mut self) {

        self.sync_draft_inputs();

        let mut seq = self.settings.mcp.len() + 1;

        while self.settings.mcp.iter().any(|s| s.name == format!("mcp_{seq}")) {

            seq += 1;
        }

        self.draft = Some(Draft {
            is_new:       true,
            index:        None,
            name:         format!("mcp_{seq}"),
            scope:        "project".into(),
            transport:    "stdio".into(),
            command_line: String::new(),
            url:          String::new(),
            scope_open:   false,
            error:        None,
        });

        self.load_draft_inputs();

        self.view.scroll_to_bottom();

        self.refresh();
    }

    fn start_edit_mcp(&mut self, index: usize) {

        let Some(server) = self.settings.mcp.get(index) else {

            return;
        };

        let command_line = server
            .command
            .as_deref()
            .map(|cmd| format_command_line(cmd, &server.args))
            .unwrap_or_default();

        self.draft = Some(Draft {
            is_new: false,
            index: Some(index),
            name: server.name.clone(),
            scope: server.scope.as_deref().unwrap_or("project").to_owned(),
            transport: server.transport.clone(),
            command_line,
            url: server.url.clone().unwrap_or_default(),
            scope_open: false,
            error: None,
        });

        self.load_draft_inputs();

        if index + 1 == self.settings.mcp.len() {

            self.view.scroll_to_bottom();
        }

        self.refresh();
    }

    fn build_draft_server(&self, d: &Draft) -> Result<Server> {

        let name = d.name.trim();

        ensure!(!name.is_empty(), "MCP 名称不能为空");

        let (command, args, url) = if d.transport == "stdio" {

            let (exe, parsed_args) = parse_command_line(&d.command_line)?;

            (Some(exe), parsed_args, None)
        } else {

            let raw_url = d.url.trim();

            ensure!(!raw_url.is_empty(), "URL 不能为空");

            (None, Vec::new(), Some(raw_url.to_owned()))
        };

        Ok(Server {
            name: name.to_owned(),
            transport: d.transport.clone(),
            command,
            args,
            url,
            scope: Some(d.scope.clone()),
        })
    }

    fn try_save_mcp(&mut self) -> Result<()> {

        self.sync_draft_inputs();

        let Some(d) = self.draft.as_ref() else {

            return Ok(());
        };

        let server = self.build_draft_server(d)?;

        let mut next = self.settings.clone();

        if d.is_new {

            next.mcp.push(server.clone());
        } else if let Some(idx) = d.index
            && idx < next.mcp.len()
        {

            let old_name = next.mcp[idx].name.clone();

            self.probes.remove(&old_name);

            next.mcp[idx] = server.clone();
        }

        next.validate()?;

        next.save(&self.node.home)?;

        self.probes.remove(&server.name);

        self.settings = next;

        self.draft = None;

        Ok(())
    }

    fn save_mcp(&mut self) {

        if let Err(e) = self.try_save_mcp()
            && let Some(d) = self.draft.as_mut()
        {

            d.error = Some(e.to_string());
        }

        self.refresh();
    }

    fn delete_mcp(&mut self, index: usize) -> Result<()> {

        ensure!(index < self.settings.mcp.len(), "MCP 条目不存在");

        let mut next = self.settings.clone();

        let removed = next.mcp.remove(index);

        next.save(&self.node.home)?;

        self.probes.remove(&removed.name);

        self.settings = next;

        self.draft = None;

        self.refresh();

        Ok(())
    }

    fn probe_mcp(&mut self, index: usize) -> Result<()> {

        let server = self.settings.mcp.get(index).context("MCP 条目不存在")?.clone();

        let dir = self
            .projects
            .first()
            .map(|s| s.project.test.remote_workdir.clone())
            .unwrap_or_else(|| self.node.home.clone());

        ensure!(dir.is_dir(), "工作目录不可用");

        let name = server.name.clone();

        self.probes.insert(name.clone(), ProbeStatus::Testing);

        self.refresh();

        let events = self.events.clone();

        self.runtime.spawn(async move {

            let outcome = tokio::time::timeout(Duration::from_secs(36), bridge::probe(&server, &dir)).await;

            let result = match outcome {
                Ok(Ok(count)) => Ok(count),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("连接检查超时".into()),
            };

            let _ = events.send(AsyncEvent::Probe { name, result });
        });

        Ok(())
    }

    fn save_port(&mut self) -> Result<()> {

        let port: u16 = self
            .view
            .port
            .value()
            .trim()
            .parse()
            .ok()
            .filter(|p| *p != 0)
            .context("端口必须是 1 至 65535 的整数")?;

        let mut next = self.settings.clone();

        next.node.port = port;

        next.save(&self.node.home)?;

        self.settings = next;

        self.populate();

        self.refresh();

        Ok(())
    }

    fn toggle_discovery(&mut self) -> Result<()> {

        let mut next = self.settings.clone();

        next.node.discovery = !next.node.discovery;

        next.save(&self.node.home)?;

        self.settings = next;

        self.refresh();

        Ok(())
    }

    fn toggle_autostart(&mut self) -> Result<()> {

        let old = self.settings.node.autostart;

        let target = !old;

        startup::set(target)?;

        let mut next = self.settings.clone();

        next.node.autostart = target;

        if let Err(e) = next.save(&self.node.home) {

            let _ = startup::set(old);

            return Err(e);
        }

        self.settings = next;

        self.refresh();

        Ok(())
    }

    fn open_log(&self) -> Result<()> {

        let log = self.node.home.join("operations.log");

        let editor =
            PathBuf::from(std::env::var_os("SystemRoot").context("缺少 SystemRoot")?).join("System32/notepad.exe");

        std::process::Command::new(editor).arg(log).spawn()?;

        Ok(())
    }

    fn handle_hit(&mut self, hit: Hit) -> Result<()> {

        match hit {
            Hit::OpenLog => self.open_log()?,
            Hit::Hide => self.view.show(false),
            Hit::SwitchTab(tab) => {

                self.sync_draft_inputs();

                if let Some(d) = self.draft.as_mut() {

                    d.scope_open = false;
                }

                if self.tab != tab {

                    self.tab = tab;

                    self.view.reset_scroll();
                }

                self.refresh();
            },
            Hit::Copy(kind) => {

                let val = match kind {
                    CopyKind::Address => self.copy_addr.clone(),
                    CopyKind::Fingerprint => self.node.id.clone(),
                };

                self.view.copy_to_clipboard(&val);

                self.copied = Some((kind, Instant::now() + Duration::from_millis(1400)));

                self.refresh();
            },
            Hit::StopSession(idx) => {

                let session = self.projects.get(idx).context("测试会话已结束")?.clone();

                if self.view.confirm(&format!(
                    "结束测试并执行清理脚本？\r\n{}",
                    session.project.test.remote_workdir.display()
                )) {

                    let node = self.node.clone();

                    let events = self.events.clone();

                    self.runtime.spawn(async move {

                        match session.end(&node, "tray").await {
                            Ok(_) => {

                                let _ = events.send(AsyncEvent::Refresh);
                            },
                            Err(e) => {

                                let _ = events.send(AsyncEvent::Alert(e.to_string()));
                            },
                        }
                    });
                }
            },
            Hit::TestMcp(idx) => self.probe_mcp(idx)?,
            Hit::EditMcp(idx) => self.start_edit_mcp(idx),
            Hit::NewMcp => self.start_new_mcp(),
            Hit::ToggleScopeMenu => {

                self.sync_draft_inputs();

                if let Some(d) = self.draft.as_mut() {

                    d.scope_open = !d.scope_open;
                }

                self.refresh();
            },
            Hit::PickScope(scope) => {

                self.sync_draft_inputs();

                if let Some(d) = self.draft.as_mut() {

                    d.scope = scope.to_owned();

                    d.scope_open = false;
                }

                self.refresh();
            },
            Hit::CloseScopeMenu => {

                self.sync_draft_inputs();

                if let Some(d) = self.draft.as_mut() {

                    d.scope_open = false;
                }

                self.refresh();
            },
            Hit::PickTransport(tr) => {

                self.sync_draft_inputs();

                if let Some(d) = self.draft.as_mut() {

                    d.transport = tr.to_owned();

                    d.scope_open = false;

                    d.error = None;
                }

                self.load_draft_inputs();

                self.refresh();
            },
            Hit::DeleteMcp(idx) => self.delete_mcp(idx)?,
            Hit::CancelMcp => {

                self.draft = None;

                self.refresh();
            },
            Hit::SaveMcp => self.save_mcp(),
            Hit::ToggleInvite => {

                {

                    let mut access = self.node.access.lock().unwrap();

                    if access.invitation().is_some() {

                        access.close();
                    } else {

                        access.open()?;
                    }
                }

                self.refresh();
            },
            Hit::RevokePeer(idx) => {

                let (peer, name) = self.peers.get(idx).context("控制端不存在")?.clone();

                let target = if name.is_empty() {

                    peer.clone()
                } else {

                    format!("{name}\r\n{peer}")
                };

                if self
                    .view
                    .confirm(&format!("取消配对此控制端，并结束它的远程项目？\r\n{target}"))
                {

                    let node = self.node.clone();

                    let events = self.events.clone();

                    self.runtime.spawn(async move {

                        match node.revoke(&peer).await {
                            Ok(()) => {

                                let _ = events.send(AsyncEvent::Refresh);
                            },
                            Err(e) => {

                                let _ = events.send(AsyncEvent::Alert(e.to_string()));
                            },
                        }
                    });
                }
            },
            Hit::SavePort => self.save_port()?,
            Hit::ToggleDiscovery => self.toggle_discovery()?,
            Hit::ToggleAutostart => self.toggle_autostart()?,
            Hit::FocusInput(field) => {

                self.view.focus_input(field);

                self.refresh();
            },
        }

        Ok(())
    }

    fn handle_escape(&mut self) {

        if let Some(d) = self.draft.as_mut()
            && d.scope_open
        {

            d.scope_open = false;

            self.refresh();

            return;
        }

        if self.draft.is_some() {

            self.draft = None;

            self.refresh();

            return;
        }

        self.view.show(false);
    }
}

fn resolve_addresses(bound: SocketAddr) -> (String, String) {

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

        if let Some(first) = values.first().cloned() {

            return (values.join("  "), first);
        }
    }

    let single = bound.to_string();

    (single.clone(), single)
}

pub fn run(node: &Arc<Node>, address: SocketAddr, runtime: Handle) -> Result<()> {

    let (tx, rx) = mpsc::channel();

    let (display_addr, copy_addr) = resolve_addresses(address);

    let settings = Config::load(&node.home)?;

    let initial_peers = node.access.lock().unwrap().peers();

    let initial_tab = if initial_peers.is_empty() {

        Tab::Access
    } else {

        Tab::Live
    };

    let mut panel = Panel {
        view: Form::new(&format!("DevRelay Node {VERSION}"))?,
        node,
        settings,
        tab: initial_tab,
        display_addr,
        copy_addr,
        peers: initial_peers,
        projects: Vec::new(),
        probes: BTreeMap::new(),
        draft: None,
        copied: None,
        runtime,
        events: tx,
    };

    panel.populate();

    panel.refresh();

    panel.view.notify()?;

    if panel.peers.is_empty() {

        panel.view.show(true);
    }

    while !node.shutdown.is_cancelled() {

        let event = panel.view.next()?;

        for async_ev in rx.try_iter() {

            match async_ev {
                AsyncEvent::Alert(msg) => {

                    panel.refresh();

                    panel.view.warn(&msg);
                },
                AsyncEvent::Refresh => panel.refresh(),
                AsyncEvent::Probe { name, result } => {

                    let status = match result {
                        Ok(n) => ProbeStatus::Ok(n),
                        Err(e) => ProbeStatus::Err(e),
                    };

                    panel.probes.insert(name, status);

                    if panel.view.visible() {

                        panel.refresh();
                    }
                },
            }
        }

        match event {
            Event::MenuShow => {

                if let Some(d) = panel.draft.as_mut() {

                    d.scope_open = false;
                }

                panel.refresh();

                panel.view.show(true);
            },
            Event::MenuInvite => {
                if let Err(e) = panel.node.access.lock().unwrap().open() {

                    panel.view.warn(&format!("{e:#}"));
                } else {

                    panel.tab = Tab::Access;

                    panel.refresh();

                    panel.view.show(true);
                }
            },
            Event::MenuLog => {
                if let Err(e) = panel.open_log() {

                    panel.view.warn(&format!("{e:#}"));
                }
            },
            Event::MenuExit => {

                panel.projects = panel.node.sessions().into_iter().filter(|s| s.active()).collect();

                if panel.projects.is_empty() || panel.view.confirm("退出将结束所有活动测试并运行清理脚本。确定继续吗？")
                {

                    break;
                }
            },
            Event::Escape => panel.handle_escape(),
            Event::Hit(hit) => {
                if let Err(e) = panel.handle_hit(hit) {

                    panel.view.warn(&format!("{e:#}"));
                }
            },
            Event::EditChanged => {
                if panel.view.visible() {

                    panel.refresh();
                }
            },
            Event::Tick => {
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
