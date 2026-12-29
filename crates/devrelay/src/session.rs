use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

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
use crate::stats::{Statistics, Timing};

#[derive(Clone, Deserialize, Serialize)]

pub struct Active {
    #[serde(skip)]
    pub index:          relay_sync::Index,
    #[serde(skip)]
    pub(crate) pending: Arc<tokio::sync::RwLock<()>>,
    pub project:        Project,
    pub epoch:          String,
    pub batch:          u64,
    pub fingerprint:    String,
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
    pub stats: Statistics,
    watchers:  Mutex<BTreeMap<String, (String, tokio::task::JoinHandle<()>)>>,
    errors:    Mutex<BTreeMap<String, String>>,
    active:    Mutex<BTreeMap<String, Active>>,
    gates:     Mutex<BTreeMap<String, Arc<Gate<()>>>>,
    preparing: Mutex<BTreeMap<String, CancellationToken>>,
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
        timing: &mut Timing,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let mut project = Project::load(&self.home, Path::new(&req.root), &req.device)?;

        let (name, d) = self.device(&project.device)?;

        project.device = name.clone();

        let channel = self.channel(&name, &d).await.stage("UNAVAILABLE", "connect")?;

        ensure!(
            !cancel.is_cancelled(),
            Fault::new("CANCELLED", "begin", "项目准备已取消")
        );

        let mut begin = Request::new("begin", serde_json::to_value(&project)?);

        begin.root = root.into();

        let mut info = call(channel.clone(), &begin).await.stage("OUTCOME_UNKNOWN", "begin")?;

        let mut active = Active {
            index: Default::default(),
            pending: Default::default(),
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
            let sync_start = Instant::now();

            let result = self.sync(&mut active, channel.clone(), &cancel, false).await;

            timing.sync_ms += sync_start.elapsed().as_millis() as u64;

            let summary = result?;

            timing.synced(&summary);

            ensure!(
                !cancel.is_cancelled(),
                Fault::new("CANCELLED", "ready", "项目准备已取消")
            );

            let ready = active.request("ready", json!({}));

            let mut info = forward(channel.clone(), &ready, output, cancel.clone()).await?;

            if active.project.hooks.before_test.is_some() {
                let sync_start = Instant::now();

                let result = self.sync(&mut active, channel.clone(), &cancel, false).await;

                timing.sync_ms += sync_start.elapsed().as_millis() as u64;

                timing.synced(&result?);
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

                match call(channel, &stop).await {
                    Ok(_) => self.projects.save(&self.home, root, None)?,
                    Err(cleanup) => {
                        if cleanup
                            .downcast_ref::<Fault>()
                            .is_some_and(|f| f.code == "CLEANUP_FAILED")
                        {
                            self.projects.save(&self.home, root, None)?;
                        }

                        let mut fault = Fault::wrap(&e, "SESSION", "start", &req.id);

                        fault.message.push_str(&format!("。收尾未成功 {cleanup:#}"));

                        return Err(fault.into());
                    },
                }

                Err(e)
            },
        }
    }

    async fn verify(&self, req: &Request) -> Result<Value> {
        ensure!(
            req.args["path"].is_null() || req.args["mapping"].is_string(),
            "核对联接需要指定映射"
        );

        ensure!(
            req.args["relative"].is_null() || req.args["path"].is_string(),
            "指定子目录需要提供实际路径"
        );

        let mut report = self.preview(req).await?;

        let plans = report["plans"].as_object().context("缺少同步清单")?;

        ensure!(
            !plans.is_empty(),
            Fault::new("INVALID_MAPPING", "verify", "没有启用同步的映射")
        );

        let mut totals = serde_json::Map::new();

        for field in [
            "local_files",
            "remote_files",
            "matched",
            "missing",
            "modified",
            "unexpected",
        ] {
            let count = plans
                .values()
                .map(|p| p[field].as_u64())
                .sum::<Option<u64>>()
                .ok_or_else(|| Fault::new("INCOMPATIBLE", "verify", "执行端未提供文件统计，请升级执行端"))?;

            totals.insert(field.into(), json!(count));
        }

        report["totals"] = Value::Object(totals);

        report["ok"] = json!(
            report["changed"] == false && (req.args["path"].is_null() || report["path_check"]["matches"] == true)
        );

        Ok(report)
    }

    pub async fn project_op(
        &self,
        req: &Request,
        output: mpsc::Sender<Frame>,
        cancel: CancellationToken,
    ) -> Result<Value> {
        ensure!(Path::new(&req.root).is_absolute(), "需要项目根目录");

        let root = key(Path::new(&req.root));

        let start = Instant::now();

        let mut timing = Timing::default();

        let mut epoch = String::new();

        let result = self.dispatch(req, &root, output, cancel, &mut timing, &mut epoch).await;

        if !epoch.is_empty() {
            self.projects
                .stats
                .record(&root, &epoch, timing.finish(req, start, &result));
        }

        result
    }

    async fn dispatch(
        &self,
        req: &Request,
        root: &str,
        output: mpsc::Sender<Frame>,
        cancel: CancellationToken,
        timing: &mut Timing,
        epoch: &mut String,
    ) -> Result<Value> {
        let queue = Instant::now();

        let gate = self.projects.gate(root);

        let idle_only = req.op == "stop_if" && req.args["if_idle"] == true;

        let stop_epoch = if req.op == "stop_if" {
            let expected = req.args["if_epoch"].as_str().filter(|s| !s.is_empty());

            ensure!(idle_only || expected.is_some(), "缺少结束条件");

            ensure!(
                !self.projects.preparing.lock().unwrap().contains_key(root),
                Fault::new("BUSY", "stop", "项目正在准备，未执行条件停止")
            );

            let epoch = self.projects.session(root).map(|s| s.epoch);

            ensure!(
                expected.is_none() || expected == epoch.as_deref(),
                Fault::new("STALE_SESSION", "stop", "指定的会话已结束或被替换")
            );

            epoch
        } else {
            None
        };

        // 准备脚本运行时 start 持有项目锁。先通知它取消，再等它完成唯一一次收尾。
        if req.op == "stop"
            && (req.device.is_empty()
                || self
                    .projects
                    .session(root)
                    .is_some_and(|s| s.project.device == req.device))
            && let Some(token) = self.projects.preparing.lock().unwrap().get(root)
        {
            token.cancel();
        }

        let lock = if idle_only {
            gate.try_lock()
                .map_err(|_| Fault::new("BUSY", "stop", "项目仍在准备、同步或派发请求"))?
        } else {
            gate.lock().await
        };

        timing.queue_ms = queue.elapsed().as_millis() as u64;

        let existing = self.projects.session(root);

        if let Some(s) = &existing {
            epoch.clone_from(&s.epoch);

            timing.batch = s.batch;
        }

        ensure!(
            !cancel.is_cancelled(),
            Fault::new("CANCELLED", "dispatch", "操作已取消")
        );

        if let Some(active) = &existing {
            ensure!(
                req.epoch.is_empty() || req.epoch == active.epoch,
                Fault::new("STALE_SESSION", "watch", "已切换到其他会话")
            );

            ensure!(
                req.device.is_empty() || req.device == active.project.device,
                "运行期间不能更换设备"
            );
        }

        if req.op == "verify" || (req.op == "sync" && req.args["dry_run"] == true) {
            let check = Instant::now();

            let result = if req.op == "verify" {
                self.verify(req).await
            } else {
                self.preview(req).await
            };

            timing.forward_ms = check.elapsed().as_millis() as u64;

            return result;
        }

        if req.op == "start" {
            // 同一代次始终使用开始时的设备与映射，项目文件可能已被修改或移除。
            if let Some(active) = &existing {
                let channel = self.session_channel(active).await?;

                let probe = active.request("heartbeat", json!({}));

                match call(channel, &probe).await {
                    Ok(mut info) if matches!(info["state"].as_str(), Some("ready" | "blocked")) => {
                        info["reused"] = json!(true);

                        return Ok(info);
                    },
                    Ok(info) if matches!(info["state"].as_str(), Some("closed" | "cleanup_failed")) => {},
                    Ok(_) => return Err(Fault::new("BUSY", "start", "已有测试正在准备或停止，请先检查状态").into()),
                    Err(e)
                        if e.downcast_ref::<Fault>()
                            .is_some_and(|f| matches!(f.code.as_str(), "STALE_SESSION" | "NO_ACTIVE_TEST")) => {},
                    Err(e) => return Err(e),
                }

                self.projects.save(&self.home, root, None)?;
            }

            let prepare = cancel.child_token();

            self.projects
                .preparing
                .lock()
                .unwrap()
                .insert(root.to_owned(), prepare.clone());

            let result = self.start(req, root, &output, timing, prepare).await;

            if let Ok(v) = &result
                && let Some(id) = v["epoch"].as_str()
            {
                *epoch = id.to_owned();
            }

            self.projects.preparing.lock().unwrap().remove(root);

            return result;
        }

        if req.op == "stop_if" {
            ensure!(
                existing.as_ref().map(|s| &s.epoch) == stop_epoch.as_ref(),
                Fault::new("STALE_SESSION", "stop", "已切换到其他会话")
            );
        }

        if matches!(req.op.as_str(), "stop" | "stop_if") && existing.is_none() {
            return Ok(json!({"state":"closed","already_closed":true}));
        }

        let mut active = existing.ok_or_else(|| Fault::new("NO_ACTIVE_TEST", "session", "请先运行 devrelay start"))?;

        if req.op == "watch" && req.args["notification"] == true && active.index.changes_confirmed(active.batch) {
            timing.shared_sync = true;

            return Ok(json!({"batch":active.batch,"changed":false,"coalesced":true}));
        }

        let channel = self.session_channel(&active).await?;

        if matches!(req.op.as_str(), "list_tools" | "describe_tool") && active.project.mapping.iter().any(|m| m.sync) {
            let mut probe = active.request(&req.op, req.args.clone());

            probe.args["cached_only"] = json!(true);

            let cached = call(channel.clone(), &probe).await.stage("UNAVAILABLE", "mcp.cache")?;

            if !cached.is_null() {
                return Ok(cached);
            }
        }

        timing.shared_sync =
            matches!(req.op.as_str(), "run" | "call_tool") && active.index.confirmed_since(queue, active.batch);

        if !timing.shared_sync
            && matches!(
                req.op.as_str(),
                "sync" | "watch" | "run" | "call_tool" | "list_tools" | "describe_tool"
            )
        {
            let sync_start = Instant::now();

            let result = self.sync(&mut active, channel.clone(), &cancel, req.op == "sync").await;

            timing.sync_ms = sync_start.elapsed().as_millis() as u64;

            if let Err(e) = &result {
                self.projects.watch_error(root, &format!("{e:#}"));
            } else {
                self.projects.watch_error(root, "");
            }

            let summary = result?;

            active.index.confirm(sync_start, active.batch);

            timing.synced(&summary);

            if req.op == "sync" || req.op == "watch" {
                return Ok(summary);
            }
        }

        let mut r = active.request(&req.op, req.args.clone());

        r.id = req.id.clone();

        if matches!(req.op.as_str(), "stop" | "stop_if") {
            let _exclusive = if idle_only {
                Some(
                    active
                        .pending
                        .try_write()
                        .map_err(|_| Fault::new("BUSY", "stop", "控制端仍有调用正在执行"))?,
                )
            } else {
                None
            };

            let value = match call(channel, &r).await.stage("OUTCOME_UNKNOWN", "stop") {
                Ok(v) => v,
                Err(e) => {
                    if e.downcast_ref::<Fault>().is_some_and(|f| {
                        matches!(f.code.as_str(), "CLEANUP_FAILED" | "STALE_SESSION" | "NO_ACTIVE_TEST")
                    }) {
                        self.projects.save(&self.home, root, None)?;
                    }

                    return Err(e);
                },
            };

            if value["state"] == "closed" || value["state"] == "cleanup_failed" {
                self.projects.save(&self.home, root, None)?;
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

        ensure!(
            !cancel.is_cancelled(),
            Fault::new("CANCELLED", "dispatch", "操作已取消")
        );

        if r.op == "call_tool" {
            r.args["measure"] = json!(true);
        }

        let _pending = active.pending.read().await;

        drop(lock);

        let dispatch = Instant::now();

        let result = if matches!(r.op.as_str(), "upload_file" | "download_file") {
            relay_sync::transfer::client(channel.clone(), &active.project, &self.home, &r, &cancel).await
        } else {
            forward(channel.clone(), &r, &output, cancel).await
        };

        timing.forward_ms = dispatch.elapsed().as_millis() as u64;

        match result {
            Ok(mut v) if r.op == "call_tool" && v["measured_request"] == r.id => {
                timing.downstream_ms = v["downstream_ms"].as_u64();

                Ok(v["result"].take())
            },
            Err(e)
                if matches!(
                    r.op.as_str(),
                    "run" | "call_tool" | "start_recording" | "stop_recording"
                ) && e.downcast_ref::<Fault>().is_some_and(|f| f.code == "OUTCOME_UNKNOWN") =>
            {
                let inspect = Request::new("inspect", json!({"target":r.id}));

                if let Ok(Ok(known)) = timeout(Duration::from_secs(5), call(channel, &inspect)).await {
                    if r.op == "run" && known["state"] == "completed" && known["exit_code"].is_i64() {
                        return Ok(
                            json!({"kind":"exit","exit_code":known["exit_code"],"duration_ms":known["duration_ms"],
                            "output_complete":false,"recovered":true}),
                        );
                    }

                    let mut fault = Fault::wrap(&e, "OUTCOME_UNKNOWN", "receive", &r.id);

                    fault.details = Some(Box::new(known));

                    return Err(fault.into());
                }

                Err(e)
            },
            other => other,
        }
    }

    pub async fn monitor(weak: Weak<Self>) {
        let mut workers = BTreeMap::<(String, String), tokio::task::JoinHandle<()>>::new();

        loop {
            sleep(Duration::from_secs(1)).await;

            let Some(state) = weak.upgrade() else {
                break;
            };

            workers.retain(|_, task| !task.is_finished());

            let sessions = state.projects.active.lock().unwrap().clone();

            for (root, session) in sessions {
                workers
                    .entry((root.clone(), session.epoch.clone()))
                    .or_insert_with(|| tokio::spawn(Self::heartbeat(weak.clone(), root, session)));
            }
        }
    }

    async fn heartbeat(weak: Weak<Self>, root: String, session: Active) {
        let mut attempts = 0u32;

        loop {
            let Some(state) = weak.upgrade() else {
                break;
            };

            if !state.projects.session(&root).is_some_and(|s| s.epoch == session.epoch) {
                break;
            }

            let heartbeat = session.request("heartbeat", json!({}));

            let reply = timeout(Duration::from_secs(12), async {
                let channel = state.session_channel(&session).await?;

                call(channel, &heartbeat).await
            })
            .await
            .stage("UNAVAILABLE", "heartbeat")
            .and_then(|r| r);

            let ended = match &reply {
                Ok(v) => matches!(v["state"].as_str(), Some("closed" | "cleanup_failed")),
                Err(e) => e
                    .downcast_ref::<Fault>()
                    .is_some_and(|f| matches!(f.code.as_str(), "NO_ACTIVE_TEST" | "STALE_SESSION" | "UNAUTHORIZED")),
            };

            if ended {
                let gate = state.projects.gate(&root);

                let _lock = gate.lock().await;

                if state.projects.session(&root).is_some_and(|s| s.epoch == session.epoch) {
                    let _ = state.projects.save(&state.home, &root, None);
                }

                break;
            }

            let delay = if let Ok(status) = reply {
                if matches!(status["state"].as_str(), Some("ready" | "blocked")) {
                    state.watch_sessions();

                    if attempts > 0 && session.project.mapping.iter().any(|m| m.sync) {
                        let probe = Request {
                            root: session.project.root.to_string_lossy().into_owned(),
                            epoch: session.epoch.clone(),
                            ..Request::new("watch", json!({}))
                        };

                        let state = state.clone();

                        tokio::spawn(async move {
                            let _ = state
                                .project_op(&probe, mpsc::channel(1).0, CancellationToken::new())
                                .await;
                        });
                    }
                }

                if attempts > 0 {
                    let _ = storage::audit(&state.home, &format!("{} reconnected", session.epoch));
                }

                attempts = 0;

                Duration::from_secs(5)
            } else {
                if attempts == 0 {
                    session.index.invalidate();

                    let _ = storage::audit(&state.home, &format!("{} heartbeat interrupted", session.epoch));
                }

                attempts = (attempts + 1).min(6);

                let max = (1000u64 << (attempts - 1)).min(30_000);

                let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]);

                Duration::from_millis(max * (768 + jitter) / 1024)
            };

            drop(state);

            sleep(delay).await;
        }
    }
}
