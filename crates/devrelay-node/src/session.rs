use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use relay_core::config::{Disconnect, Project};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, new_id};
use relay_protocol::identity::fingerprint;
use serde_json::{Value, json};
use tokio::sync::{Mutex as Gate, Notify};
use tokio_util::sync::CancellationToken;

use crate::command;
use crate::recording::Recording;
use crate::service::Node;

#[cfg(test)]
#[path = "tests/session.rs"]
mod tests;

#[derive(PartialEq, Eq, Debug, Clone, Copy)]

pub enum Phase {
    Preparing,
    Ready,
    Blocked,
    Stopping,
    Closed,
    CleanupFailed,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::Blocked => "blocked",
            Self::Stopping => "stopping",
            Self::Closed => "closed",
            Self::CleanupFailed => "cleanup_failed",
        }
    }

    fn ended(self) -> bool {
        matches!(self, Self::Closed | Self::CleanupFailed)
    }
}

struct State {
    phase:       Phase,
    batch:       u64,
    heartbeat:   Instant,
    active:      Instant,
    lost:        Option<Instant>,
    calls:       BTreeMap<String, CancellationToken>,
    cleanup:     Option<String>,
    initialized: bool,
    reason:      String,
}

pub struct Session {
    pub index:    relay_sync::Index,
    pub services: crate::bridge::Services,
    pub peer:     String,
    pub root:     String,
    pub epoch:    String,
    pub project:  Project,
    recording:    Recording,
    state:        Mutex<State>,
    pub gate:     Gate<()>,
    drained:      Notify,
    ending:       Gate<()>,
}

pub type Sessions = Mutex<BTreeMap<(String, String), Arc<Session>>>;

pub struct Action<'a> {
    session:    &'a Session,
    id:         String,
    pub cancel: CancellationToken,
    activity:   bool,
}

impl Drop for Action<'_> {
    fn drop(&mut self) {
        let mut state = self.session.state.lock().unwrap();

        state.calls.remove(&self.id);

        if self.activity {
            state.active = Instant::now();
        }

        if state.calls.is_empty() {
            self.session.drained.notify_one();
        }
    }
}

fn absent() -> Fault {
    Fault::new("NO_ACTIVE_TEST", "session", "项目尚未启动或已结束")
}

fn stale() -> Fault {
    Fault::new("STALE_SESSION", "session", "会话代次已过期，请核对项目状态")
}

impl Session {
    fn create(peer: &str, root: &str, project: Project) -> Self {
        let now = Instant::now();

        Self {
            index: Default::default(),
            peer: peer.to_owned(),
            root: root.to_owned(),
            services: crate::bridge::Services::default(),
            epoch: new_id(),
            project,
            recording: Recording::default(),
            gate: Gate::new(()),
            drained: Notify::new(),
            ending: Gate::new(()),
            state: Mutex::new(State {
                phase:       Phase::Preparing,
                batch:       0,
                heartbeat:   now,
                active:      now,
                lost:        None,
                calls:       BTreeMap::new(),
                cleanup:     None,
                initialized: false,
                reason:      String::new(),
            }),
        }
    }

    pub fn active(&self) -> bool {
        !self.state.lock().unwrap().phase.ended()
    }

    pub fn status(&self) -> Value {
        let s = self.state.lock().unwrap();

        json!({"epoch":self.epoch,"state":s.phase.name(),"batch":s.batch,"root":self.project.root,
            "remote_workdir":self.project.test.remote_workdir,"active_calls":s.calls.len(),"reason":s.reason,
            "disconnected":s.lost.is_some(),"idle_s":s.active.elapsed().as_secs(),"recording":self.recording.active()})
    }

    pub fn synced(&self, success: bool, changed: bool) -> u64 {
        let mut s = self.state.lock().unwrap();

        if success {
            if changed || s.batch == 0 {
                s.batch += 1;

                s.active = Instant::now();
            }

            if s.phase == Phase::Blocked {
                s.phase = Phase::Ready;
            }
        } else if s.phase == Phase::Ready {
            s.phase = Phase::Blocked;
        }

        s.batch
    }

    fn pulse(&self) {
        let mut s = self.state.lock().unwrap();

        s.heartbeat = Instant::now();

        if let Some(from) = s.lost.take() {
            self.index.invalidate();

            let gap = from.elapsed();

            s.active = std::cmp::min(Instant::now(), s.active + gap);
        }
    }

    pub fn expiry(&self, now: Instant) -> Option<&'static str> {
        let mut s = self.state.lock().unwrap();

        if s.phase.ended() || s.phase == Phase::Stopping {
            return None;
        }

        let test = &self.project.test;

        if now.duration_since(s.heartbeat) >= Duration::from_secs(15) {
            let lost = s.lost.get_or_insert(now);

            return match test.disconnect_policy {
                Disconnect::Immediate => Some("disconnected"),
                Disconnect::Timeout if now.duration_since(*lost).as_secs() >= test.disconnect_timeout => {
                    Some("disconnected")
                },
                _ => None,
            };
        }

        if self.recording.active() {
            s.active = now;
            return None;
        }

        (test.idle_timeout != 0 && s.calls.is_empty() && now.duration_since(s.active).as_secs() >= test.idle_timeout)
            .then_some("idle")
    }

    pub fn enter(&self, r: &Request, needs_ready: bool, activity: bool) -> Result<Action<'_>> {
        let mut s = self.state.lock().unwrap();

        ensure!(!s.phase.ended() && s.phase != Phase::Stopping, absent());

        if needs_ready {
            ensure!(
                s.phase == Phase::Ready && s.batch >= r.batch,
                Fault::new("SYNC_BLOCKED", "session", "项目未就绪或同步批次尚未提交")
            );
        }

        ensure!(!s.calls.contains_key(&r.id), "重复请求");

        let cancel = CancellationToken::new();

        s.calls.insert(r.id.clone(), cancel.clone());

        Ok(Action {
            session: self,
            id: r.id.clone(),
            cancel,
            activity,
        })
    }

    pub fn cancel(&self, id: &str) -> Value {
        let s = self.state.lock().unwrap();

        let pending = s.calls.get(id);

        if let Some(c) = pending {
            c.cancel();
        }

        json!({"cancelling":pending.is_some()})
    }

    async fn ready(&self, node: &Node, r: &Request) -> Result<Value> {
        let _lock = self.gate.lock().await;

        let action = self.enter(r, false, true)?;

        {
            let mut s = self.state.lock().unwrap();

            if s.phase == Phase::Ready {
                drop(s);

                return Ok(self.status());
            }

            ensure!(s.phase == Phase::Preparing && !s.initialized, "准备脚本已尝试执行");

            ensure!(
                s.batch > 0 || !self.project.mapping.iter().any(|m| m.sync),
                "首次同步尚未完成"
            );

            let hooks = &self.project.hooks;

            if let Some(script) = &hooks.before_test {
                ensure!(script.is_file(), "找不到启动脚本 {}", script.display());
            }

            if let Some(script) = &hooks.after_test {
                s.cleanup = Some(fingerprint(
                    &std::fs::read(script).with_context(|| format!("无法读取清理脚本 {}", script.display()))?,
                ));
            }

            s.initialized = true;
        }

        command::hook(
            &self.project.hooks.before_test,
            &self.project.test.remote_workdir,
            &action.cancel,
        )
        .await?;

        {
            let mut s = self.state.lock().unwrap();

            ensure!(s.phase == Phase::Preparing, absent());

            node.journal.record(&self.peer, &self.root, &self.epoch, "ready")?;

            s.phase = Phase::Ready;
        }

        drop(action);

        Ok(self.status())
    }

    async fn cleanup(&self) -> Result<()> {
        let path = &self.project.hooks.after_test;

        let expected = self.state.lock().unwrap().cleanup.clone();

        if let (Some(script), Some(expected)) = (path, expected) {
            ensure!(
                fingerprint(&std::fs::read(script)?) == expected,
                "清理脚本已变更，请手动核对"
            );

            command::hook(path, &self.project.test.remote_workdir, &CancellationToken::new()).await?;
        }

        Ok(())
    }

    fn begin_stop(&self, reason: &str, if_idle: bool) -> Result<bool> {
        let mut s = self.state.lock().unwrap();

        if s.phase.ended() || s.phase == Phase::Stopping {
            return Ok(false);
        }

        // 与 enter 共用状态锁，检查空闲和切换阶段之间不能插入新请求。
        ensure!(
            !if_idle || (s.calls.is_empty() && s.phase != Phase::Preparing && !self.recording.active()),
            Fault::new("BUSY", "stop", "项目仍在准备、执行调用或录屏，已保留会话")
        );

        s.phase = Phase::Stopping;

        s.reason = reason.to_owned();

        for token in s.calls.values() {
            token.cancel();
        }

        Ok(true)
    }

    pub async fn end(&self, node: &Node, reason: &str) -> Result<Value> {
        self.stop(node, reason, false).await
    }

    async fn stop(&self, node: &Node, reason: &str, if_idle: bool) -> Result<Value> {
        let _ending = self.ending.lock().await;

        if !self.begin_stop(reason, if_idle)? {
            return Ok(self.status());
        }

        let recording = if self.recording.active() {
            self.recording.stop(None).await.map(|_| ())
        } else {
            Ok(())
        };

        while !self.state.lock().unwrap().calls.is_empty() {
            self.drained.notified().await;
        }

        let _lock = self.gate.lock().await;

        self.index.clear();

        self.services.close().await;

        let cleanup = self.cleanup().await;

        let phase = if cleanup.is_ok() && recording.is_ok() {
            Phase::Closed
        } else {
            Phase::CleanupFailed
        };

        self.state.lock().unwrap().phase = phase;

        node.journal.record(&self.peer, &self.root, &self.epoch, phase.name())?;

        node.log(&format!("{} {} {reason}", self.epoch, phase.name()));

        if let Err(e) = cleanup {
            return Err(Fault::new("CLEANUP_FAILED", "after_test", format!("{e:#}")).into());
        }

        if let Err(e) = recording {
            return Err(Fault::new("CLEANUP_FAILED", "recording", format!("{e:#}")).into());
        }
        Ok(self.status())
    }
}

impl Node {
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        self.sessions.lock().unwrap().values().cloned().collect()
    }

    pub fn begin(&self, peer: &str, r: &Request) -> Result<Value> {
        let project: Project = serde_json::from_value(r.args.clone())?;

        ensure!(relay_core::config::key(&project.root) == r.root, "项目根与请求不一致");

        let mut sessions = self.sessions.lock().unwrap();

        let key = (peer.to_owned(), r.root.clone());

        if let Some(existing) = sessions.get(&key).filter(|s| s.active()) {
            ensure!(
                existing.project.digest()? == project.digest()?,
                Fault::new("BUSY", "begin", "项目正在使用另一份配置")
            );

            let mut v = existing.status();

            v["reused"] = json!(true);

            return Ok(v);
        }

        ensure!(project.test.remote_workdir.is_absolute(), "远程工作目录需要绝对路径");

        relay_sync::prepare_workdir(&project, &self.home).context("无法准备工作目录")?;

        let s = Arc::new(Session::create(peer, &r.root, project));

        self.journal.record(peer, &s.root, &s.epoch, "preparing")?;

        let mut v = s.status();

        v["reused"] = json!(false);

        sessions.insert(key, s);

        Ok(v)
    }

    pub fn lookup(&self, peer: &str, r: &Request) -> Result<Arc<Session>> {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(&(peer.to_owned(), r.root.clone()))
            .cloned()
            .ok_or_else(absent)?;

        ensure!(r.epoch == session.epoch, stale());

        session.pulse();

        Ok(session)
    }

    pub async fn session_op(&self, peer: &str, r: &Request, tx: &relay_protocol::Output) -> Result<Value> {
        let session = self.lookup(peer, r)?;

        match r.op.as_str() {
            "list_tools" | "call_tool" | "describe_tool" => session.downstream(self, r).await,
            "read_file" | "read_image" | "list_directory" | "search_files" | "search_content" | "file_info"
            | "tail_file" | "read_changes" | "wait_for_content" | "batch_read" => {
                let action = session.enter(r, false, true)?;

                let project = session.project.clone();

                let request = r.clone();

                let cancel = action.cancel.clone();

                tokio::task::spawn_blocking(move || crate::files::inspect(&project, &request, &cancel)).await?
            },
            "list_windows" | "get_window_info" => {
                let _action = session.enter(r, false, true)?;

                let request = r.clone();

                tokio::task::spawn_blocking(move || {
                    use relay_windows::desktop;

                    if request.op == "get_window_info" {
                        return desktop::info(request.arg("window_id")?);
                    }

                    let (items, displays) = desktop::list()?;
                    let mut page = crate::page::paginate(&request, items)?;

                    page["displays"] = json!(displays);

                    Ok(page)
                })
                .await?
                .stage("DESKTOP_UNAVAILABLE", "desktop")
            },
            "capture_window" | "capture_screen" => {
                let action = session.enter(r, false, true)?;

                tokio::select! {
                    biased;
                    _ = action.cancel.cancelled() => Err(Fault::new("CANCELLED", "desktop", "已取消截图").into()),
                    result = self.capture.run(r) => result.stage("DESKTOP_UNAVAILABLE", "desktop"),
                }
                .inspect_err(|error| {
                    self.log(&format!("{} {} {error}", r.id, r.op));
                })
            },
            "start_recording" => {
                let lock = session.gate.lock().await;
                let action = session.enter(r, true, true)?;
                drop(lock);
                session
                    .recording
                    .start(&self.capture, &session.project, &self.home, r, &action.cancel)
                    .await
            },
            "recording_status" => {
                let _action = session.enter(r, false, true)?;
                Ok(session.recording.status())
            },
            "stop_recording" => {
                let _action = session.enter(r, false, true)?;
                let expected = r
                    .args
                    .get("recording_id")
                    .map(|value| {
                        value
                            .as_str()
                            .filter(|id| !id.trim().is_empty())
                            .context("recording_id 必须为非空字符串")
                    })
                    .transpose()
                    .stage("INVALID_ARGUMENT", "recording")?;
                session.recording.stop(expected).await
            },
            "heartbeat" => Ok(session.status()),
            "ready" => session.ready(self, r).await,
            "stop" => session.end(self, "stop").await,
            "stop_if" => {
                let idle = r.args["if_idle"] == true;

                if let Some(expected) = r.args.get("if_epoch").filter(|v| !v.is_null()) {
                    ensure!(expected.as_str() == Some(session.epoch.as_str()), stale());
                } else {
                    ensure!(idle, "缺少结束条件");
                }

                session.stop(self, "stop", idle).await
            },
            "cancel" => Ok(session.cancel(r.arg("target")?)),
            "run" => {
                let lock = session.gate.lock().await;

                let action = session.enter(r, true, true)?;

                drop(lock);

                let cmd = serde_json::from_value(r.args.clone())?;

                command::execute(&cmd, &session.project.test.remote_workdir, Some(tx), &action.cancel).await
            },
            _ => Err(Fault::new("INVALID_ARGUMENT", "dispatch", "不支持的操作").into()),
        }
    }

    pub async fn reap(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;

            for s in self.sessions() {
                if let Some(reason) = s.expiry(Instant::now()) {
                    let node = self.clone();

                    tokio::spawn(async move {
                        if let Err(e) = s.end(&node, reason).await {
                            node.log(&format!("{} cleanup failed: {e}", s.epoch));
                        }
                    });
                }
            }
        }
    }
}
