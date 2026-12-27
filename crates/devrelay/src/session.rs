use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use relay_core::config::{Project, key};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, Run, storage};
use relay_protocol::{Exchange, Frame, Parts, call};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as Gate, mpsc};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

use crate::controller::Controller;

#[derive(Clone, Deserialize, Serialize)]

pub struct Active {
    pub project:     Project,
    pub epoch:       String,
    pub batch:       u64,
    pub fingerprint: String,
}

impl Active {
    pub fn request(&self, op: &str, args: Value) -> Request {

        let mut r = Request::new(op, args);

        r.root = key(&self.project.root);

        r.epoch = self.epoch.clone();

        r.batch = self.batch;

        r
    }
}

#[derive(Default)]

pub struct Projects {
    watchers: Mutex<BTreeMap<String, (String, tokio::task::JoinHandle<()>)>>,
    errors:   Mutex<BTreeMap<String, String>>,
    active:   Mutex<BTreeMap<String, Active>>,
    gates:    Mutex<BTreeMap<String, Arc<Gate<()>>>>,
}

impl Projects {
    pub fn load(home: &Path) -> Result<Self> {

        Ok(Self {
            active: Mutex::new(storage::read_or_default(&home.join("sessions.json"))?),
            ..Self::default()
        })
    }

    pub fn watch_error(&self, root: &str, message: &str) {

        let mut errors = self.errors.lock().unwrap();

        if message.is_empty() {

            errors.remove(root);
        } else {

            errors.insert(root.to_string(), message.to_string());
        }
    }

    pub fn last_error(&self, root: &str) -> Option<String> {

        self.errors.lock().unwrap().get(root).cloned()
    }

    pub fn empty(&self) -> bool {

        self.active.lock().unwrap().is_empty()
    }

    fn gate(&self, root: &str) -> Arc<Gate<()>> {

        self.gates.lock().unwrap().entry(root.to_owned()).or_default().clone()
    }

    pub fn session(&self, root: &str) -> Option<Active> {

        self.active.lock().unwrap().get(root).cloned()
    }

    pub fn save(&self, home: &Path, root: &str, active: Option<&Active>) -> Result<()> {

        let mut guard = self.active.lock().unwrap();

        let mut next = guard.clone();

        if let Some(session) = active {

            next.insert(root.to_owned(), session.clone());
        } else {

            next.remove(root);

            self.watch_error(root, "");

            if let Some((_, watcher)) = self.watchers.lock().unwrap().remove(root) {

                watcher.abort();
            }
        }

        storage::write(&home.join("sessions.json"), &next)?;

        *guard = next;

        Ok(())
    }

    pub fn release_device(&self, home: &Path, id: &str) -> Result<()> {

        let mut guard = self.active.lock().unwrap();

        guard.retain(|_, s| s.fingerprint != id);

        storage::write(&home.join("sessions.json"), &*guard)
    }
}

async fn forward(
    channel: Channel,
    request: &Request,
    output: &mpsc::Sender<Frame>,
    cancel: CancellationToken,
) -> Result<Value> {

    let mut link = Exchange::open(channel.clone(), request)
        .await
        .stage("OUTCOME_UNKNOWN", "dispatch")?;

    let mut parts = Parts::default();

    let mut cancelling = false;

    loop {

        tokio::select! {
            biased;
            _=cancel.cancelled(),if !cancelling=>{
                cancelling=true;
                let mut abort=Request::new("cancel",json!({"target":request.id}));
                abort.root=request.root.clone();
                abort.epoch=request.epoch.clone();
                let _=timeout(Duration::from_secs(6),call(channel.clone(),&abort)).await;
            },
            result=link.next()=>{
                let chunk=result.stage("OUTCOME_UNKNOWN","receive")?;
                if matches!(chunk.kind.as_str(),"stdout"|"stderr"){
                    if !cancelling&&output.send(chunk).await.is_err(){cancel.cancel();}
                }else if let Some(value)=parts.push(chunk)?{return Ok(value);}
            },
        }
    }
}

impl Controller {
    pub fn watch_sessions(self: &Arc<Self>) {

        let active = self.projects.active.lock().unwrap().clone();

        let mut watchers = self.projects.watchers.lock().unwrap();

        for (key, session) in active {

            if !session.project.mapping.iter().any(|m| m.sync) {

                continue;
            }

            if watchers
                .get(&key)
                .is_some_and(|(epoch, task)| epoch == &session.epoch && !task.is_finished())
            {

                continue;
            }

            let task = tokio::spawn(Self::watch(Arc::downgrade(self), key.clone(), session.clone()));

            if let Some((_, old)) = watchers.insert(key, (session.epoch, task)) {

                old.abort();
            }
        }
    }

    pub async fn session_channel(&self, session: &Active) -> Result<Channel> {

        let (name, d) = self.device(&session.project.device)?;

        ensure!(
            session.fingerprint == d.fingerprint,
            Fault::new("IDENTITY_MISMATCH", "session", "已配对设备的身份变化")
        );

        self.channel(&name, &d).await.stage("UNAVAILABLE", "connect")
    }

    async fn start(
        &self,
        req: &Request,
        root: &str,
        output: &mpsc::Sender<Frame>,
        cancel: CancellationToken,
    ) -> Result<Value> {

        let mut project = Project::load(&self.home, Path::new(&req.root), &req.device)?;

        let (name, d) = self.device(&project.device)?;

        project.device = name.clone();

        let channel = self.channel(&name, &d).await.stage("UNAVAILABLE", "connect")?;

        let mut begin = Request::new("begin", serde_json::to_value(&project)?);

        begin.root = root.into();

        let mut info = call(channel.clone(), &begin).await.stage("OUTCOME_UNKNOWN", "begin")?;

        let mut active = Active {
            project,
            fingerprint: d.fingerprint,
            epoch: info["epoch"].as_str().context("没有远程会话标识")?.into(),
            batch: info["batch"].as_u64().context("没有批次")?,
        };

        if info["reused"] == true {

            ensure!(
                info["state"] == "ready" || info["state"] == "blocked",
                Fault::new("BUSY", "start", "已有测试正在准备或停止，请先检查状态")
            );

            self.projects.save(&self.home, root, Some(&active))?;

            return Ok(info);
        }

        self.projects.save(&self.home, root, Some(&active))?;

        let prepare = async {

            let summary = self.sync(&mut active, channel.clone(), &cancel, false).await?;

            let ready = active.request("ready", json!({}));

            let mut info = forward(channel.clone(), &ready, output, cancel.clone()).await?;

            if active.project.hooks.before_test.is_some() {

                self.sync(&mut active, channel.clone(), &cancel, false).await?;
            }

            info["batch"] = json!(active.batch);

            info["sync"] = summary;

            Ok::<_, anyhow::Error>(info)
        };

        match prepare.await {
            Ok(v) => {

                info = v;

                info["reused"] = json!(false);

                Ok(info)
            },
            Err(e) => {

                let stop = active.request("stop", json!({}));

                if call(channel, &stop).await.is_ok() {

                    self.projects.save(&self.home, root, None)?;
                }

                Err(e)
            },
        }
    }

    pub async fn project_op(
        &self,
        req: &Request,
        output: mpsc::Sender<Frame>,
        cancel: CancellationToken,
    ) -> Result<Value> {

        ensure!(Path::new(&req.root).is_absolute(), "需要项目根目录");

        let root = key(Path::new(&req.root));

        let gate = self.projects.gate(&root);

        let lock = gate.lock().await;

        let existing = self.projects.session(&root);

        if let Some(active) = &existing {

            ensure!(
                req.device.is_empty() || req.device == active.project.device,
                "运行期间不能更换设备"
            );
        }

        if req.op == "start" {

            return self.start(req, &root, &output, cancel).await;
        }

        if req.op == "stop" && existing.is_none() {

            return Ok(json!({"state":"closed","already_closed":true}));
        }

        let mut active = existing.ok_or_else(|| Fault::new("NO_ACTIVE_TEST", "session", "请先运行 devrelay start"))?;

        let channel = self.session_channel(&active).await?;

        if matches!(req.op.as_str(), "list_tools" | "describe_tool") && active.project.mapping.iter().any(|m| m.sync) {

            let mut probe = active.request(&req.op, req.args.clone());

            probe.args["cached_only"] = json!(true);

            let cached = call(channel.clone(), &probe).await.stage("UNAVAILABLE", "mcp.cache")?;

            if !cached.is_null() {

                return Ok(cached);
            }
        }

        if matches!(
            req.op.as_str(),
            "sync" | "watch" | "run" | "call_tool" | "list_tools" | "describe_tool"
        ) {

            let result = self.sync(&mut active, channel.clone(), &cancel, req.op == "sync").await;

            if let Err(e) = &result {

                self.projects.watch_error(&root, &format!("{e:#}"));
            } else {

                self.projects.watch_error(&root, "");
            }

            let summary = result?;

            if req.op == "sync" || req.op == "watch" {

                return Ok(summary);
            }
        }

        let mut r = active.request(&req.op, req.args.clone());

        r.id = req.id.clone();

        if req.op == "stop" {

            let value = call(channel, &r).await.stage("OUTCOME_UNKNOWN", "stop")?;

            if value["state"] == "closed" || value["state"] == "cleanup_failed" {

                self.projects.save(&self.home, &root, None)?;
            }

            return Ok(value);
        }

        if req.op == "run" {

            let mut run: Run = serde_json::from_value(req.args.clone())?;

            run.validate()?;

            if run.map_paths.unwrap_or(true) {

                active.project.map_arg(&mut run.program);

                for arg in &mut run.args {

                    active.project.map_arg(arg);
                }
            }

            r.args = serde_json::to_value(run)?;
        }

        drop(lock);

        forward(channel, &r, &output, cancel).await
    }

    pub async fn monitor(weak: Weak<Self>) {

        loop {

            sleep(Duration::from_secs(5)).await;

            let Some(state) = weak.upgrade() else {

                break;
            };

            let sessions = state.projects.active.lock().unwrap().clone();

            for (root, session) in sessions {

                let state = state.clone();

                tokio::spawn(async move {

                    let heartbeat = session.request("heartbeat", json!({}));

                    let result = async {

                        let channel = state.session_channel(&session).await?;

                        call(channel, &heartbeat).await
                    }
                    .await;

                    let ended = match result {
                        Ok(v) => v["state"] == "closed" || v["state"] == "cleanup_failed",
                        Err(e) => e
                            .downcast_ref::<Fault>()
                            .is_some_and(|f| matches!(f.code.as_str(), "STALE_SESSION" | "NO_ACTIVE_TEST")),
                    };

                    if ended {

                        let gate = state.projects.gate(&root);

                        let _guard = gate.lock().await;

                        if state.projects.session(&root).is_some_and(|s| s.epoch == session.epoch) {

                            let _ = state.projects.save(&state.home, &root, None);
                        }
                    }
                });
            }
        }
    }
}
