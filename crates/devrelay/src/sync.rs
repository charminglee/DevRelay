use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
use relay_core::config::{Project, key};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, storage};
use relay_protocol::{CHUNK, Exchange, Frame, MAX_RESULT};
use relay_sync::{Counts, Index, Manifest, Plans};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

use crate::controller::Controller;
use crate::session::Active;

async fn scan(project: Project, index: Index) -> Result<(Manifest, Counts)> {

    tokio::task::spawn_blocking(move || index.source(&project))
        .await?
        .stage("SYNC_BLOCKED", "sync.scan")
}

async fn exchange_plan(channel: Channel, r: &Request, bytes: &[u8]) -> Result<(Exchange, Value)> {

    ensure!(bytes.len() <= MAX_RESULT, "清单超过 32 MiB，请缩小映射范围");

    let mut rpc = Exchange::open(channel, r).await?;

    let mut chunks = bytes.chunks(CHUNK).peekable();

    while let Some(chunk) = chunks.next() {

        let kind = if chunks.peek().is_some() { "part" } else { "result" };

        rpc.send.send(Frame::bytes(kind, chunk.to_vec())).await?;
    }

    let plan = rpc.result().await?;

    Ok((rpc, plan))
}

async fn transmit(
    project: &Project,
    channel: Channel,
    mut r: Request,
    cancel: &CancellationToken,
    index: &Index,
) -> Result<Value> {

    let start = Instant::now();

    // 已确认过且无新通知的清单只用于提前请求计划。两端仍各自扫描，源不符时丢弃计划。
    let cached = index
        .last_manifest()
        .filter(|_| r.op == "sync" && index.changes_confirmed(r.batch));

    let parallel = cached.is_some();

    let (data, counts, source_ms, mut rpc, plan, manifest_bytes) = if let Some((digest, previous)) = cached {

        let bytes = serde_json::to_vec(&digest)?;

        let local = async {

            let (data, counts) = scan(project.clone(), index.clone()).await?;

            ensure!(
                data == *previous,
                Fault::new("SYNC_UNSTABLE", "sync.verify", "源已经变化，重新计算同步计划")
            );

            Ok::<_, anyhow::Error>((data, counts, start.elapsed().as_millis()))
        };

        let ((data, counts, elapsed), (rpc, plan)) = tokio::try_join!(local, exchange_plan(channel, &r, &bytes))?;

        (data, counts, elapsed, rpc, plan, bytes.len())
    } else {

        let (data, counts) = scan(project.clone(), index.clone()).await?;

        let source_ms = start.elapsed().as_millis();

        if r.op == "verify_path"
            && let Some(relative) = r.args["options"]["relative"].as_str()
        {

            let dir = Path::new(relative);

            let name = r.args["options"]["mapping"].as_str().context("缺少映射")?;

            let child = dir
                .components()
                .filter(|c| *c != std::path::Component::CurDir)
                .collect::<std::path::PathBuf>();

            ensure!(
                relay_core::config::safe_relative(dir)
                    && (child.as_os_str().is_empty()
                        || data
                            .get(name)
                            .and_then(|tree| tree.entries.get(&key(&child)))
                            .is_some_and(|entry| entry.dir())),
                Fault::new("INVALID_ARGUMENT", "verify", "子目录不存在或未纳入同步核验")
            );
        }

        if r.op == "sync" {

            r.args["full"] = json!(counts.full);
        }

        let bytes = serde_json::to_vec(&data)?;

        let (rpc, plan) = exchange_plan(channel, &r, &bytes).await?;

        (data, counts, source_ms, rpc, plan, bytes.len())
    };

    if matches!(r.op.as_str(), "preview" | "verify_path") {

        return Ok(plan);
    }

    let plans: Plans = serde_json::from_value(plan)?;

    for (name, delta) in &plans {

        let mapping = project
            .mapping
            .iter()
            .find(|m| m.name == *name && m.sync)
            .context("未知映射")?;

        for file in &delta.send {

            let expected = data.get(name).and_then(|tree| tree.entries.get(&key(&file.path)));

            ensure!(expected == Some(file) && !file.dir(), "不接受清单之外的文件请求");

            let mut source = tokio::fs::File::from_std(relay_sync::read_source(&mapping.local, &file.path)?);

            let mut remaining = file.size;

            while remaining > 0 {

                let n = remaining.min(CHUNK as u64) as usize;

                let mut buf = vec![0; n];

                source.read_exact(&mut buf).await?;

                rpc.send.send(Frame::bytes("chunk", buf)).await?;

                remaining -= n as u64;
            }
        }
    }

    let verify = Instant::now();

    let mut recheck = Counts::default();

    if !parallel || plans.values().any(relay_sync::Plan::changed) || !index.changes_confirmed(r.batch) {

        let (current, checked) = scan(project.clone(), index.clone()).await?;

        ensure!(
            current == data,
            Fault::new("SYNC_UNSTABLE", "sync.verify", "扫描期间源文件发生变化")
        );

        recheck = checked;
    }

    let verification_ms = verify.elapsed().as_millis();

    ensure!(!cancel.is_cancelled(), Fault::new("CANCELLED", "sync", "已取消同步"));

    rpc.send.send(Frame::bytes("commit", Vec::new())).await?;

    let mut summary = rpc.result().await?;

    if !parallel && summary["manifest_tag"].is_string() {

        let digest = index.remember_manifest(Arc::new(data))?;

        if summary["manifest_tag"] != digest {

            index.invalidate();
        }
    }

    summary["manifest_bytes"] = json!(manifest_bytes);

    summary["manifest_reused"] = json!(parallel);

    let target_ms = summary["target_scan_ms"].as_u64().unwrap_or_default();

    let commit_ms = summary["commit_ms"].as_u64().unwrap_or_default();

    summary["source_scan_ms"] = json!(source_ms);

    summary["verification_ms"] = json!(verification_ms);

    let target_ms = u128::from(target_ms);

    let scan_ms = if parallel {

        source_ms.max(target_ms)
    } else {

        source_ms + target_ms
    };

    // 传输阶段含清单序列化、网络往返与远端等候，扣除已单列的检查及提交。
    summary["transfer_ms"] = json!(
        start
            .elapsed()
            .as_millis()
            .saturating_sub(scan_ms + verification_ms + u128::from(commit_ms))
    );

    summary["source_hashed"] = json!(counts.hashed + recheck.hashed);

    summary["source_reused"] = json!(counts.reused + recheck.reused);

    Ok(summary)
}

impl Controller {
    pub async fn preview(&self, request: &Request) -> Result<Value> {

        let path = Path::new(&request.root);

        let (mut project, channel) = if let Some(active) = self.projects.session(&key(path)) {

            ensure!(
                request.device.is_empty() || request.device == active.project.device,
                "运行期间不能更换设备"
            );

            let channel = self.session_channel(&active).await?;

            (active.project, channel)
        } else {

            let project = Project::load(&self.home, path, &request.device)?;

            let (name, d) = self.device(&project.device)?;

            let channel = self.channel(&name, &d).await.stage("UNAVAILABLE", "connect")?;

            (project, channel)
        };

        if let Some(name) = request.args["mapping"].as_str() {

            ensure!(
                project.mapping.iter().any(|m| m.name == name && m.sync),
                Fault::new("INVALID_MAPPING", "preview", format!("未找到启用同步的映射 {name}"))
            );

            for m in &mut project.mapping {

                m.sync &= m.name == name;
            }
        }

        let r = if request.op == "verify" && request.args["path"].is_string() {

            Request::new("verify_path", json!({"project":project,"options":request.args}))
        } else {

            Request::new("preview", serde_json::to_value(&project)?)
        };

        transmit(&project, channel, r, &CancellationToken::new(), &Index::default())
            .await
            .stage("SYNC_BLOCKED", "preview")
    }

    pub async fn sync(
        &self,
        active: &mut Active,
        channel: Channel,
        cancel: &CancellationToken,
        manual: bool,
    ) -> Result<Value> {

        let start = Instant::now();

        if !active.project.mapping.iter().any(|m| m.sync) {

            let mut summary = relay_sync::summary(&Plans::new(), false);

            summary["batch"] = json!(0);

            summary["duration_ms"] = json!(0);

            return Ok(summary);
        }

        if manual || active.batch == 0 {

            active.index.invalidate();
        }

        for attempt in 1..=3 {

            let r = active.request("sync", json!({"manual":manual}));

            let root = r.root.clone();

            let result = tokio::select! {
                _=cancel.cancelled()=>Err(Fault::new("CANCELLED","sync","已取消同步").into()),
                result=transmit(&active.project,channel.clone(),r,cancel,&active.index)=>result.stage("SYNC_BLOCKED","sync"),
            };

            if let Err(error) = &result {

                if error
                    .downcast_ref::<Fault>()
                    .is_some_and(|f| f.code == "SYNC_UNSTABLE" && f.stage == "sync.verify")
                {

                    active.index.mark_changed();
                } else {

                    active.index.invalidate();
                }
            }

            match result {
                Ok(mut value) => {

                    value["duration_ms"] = json!(start.elapsed().as_millis());

                    let batch = value["batch"].as_u64().context("缺少同步确认")?;

                    if active.batch != batch {

                        active.batch = batch;

                        self.projects.save(&self.home, &root, Some(active))?;
                    }

                    return Ok(value);
                },
                Err(e) if attempt < 3 && e.downcast_ref::<Fault>().is_some_and(|f| f.code == "SYNC_UNSTABLE") => {

                    continue;
                },
                Err(e) => return Err(e),
            }
        }

        unreachable!()
    }

    pub async fn watch(weak: Weak<Self>, root: String, active: Active) {

        let (tx, mut rx) = mpsc::channel(1);

        let index = active.index.clone();

        let Ok(mut watcher) = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {

                match event {
                    Ok(e) if e.need_rescan() => index.invalidate(),
                    Ok(e) if e.kind.is_access() => return,
                    Ok(e) if e.kind.is_create() || e.kind.is_modify() || e.kind.is_remove() => {
                        index.mark_paths(&e.paths)
                    },
                    _ => index.invalidate(),
                }

                let _ = tx.try_send(());
            },
            Config::default().with_follow_symlinks(false),
        ) else {

            active.index.invalidate();

            if let Some(state) = weak.upgrade() {

                state.projects.watch_error(&root, "无法启动文件监听");
            }

            return;
        };

        for m in active.project.mapping.iter().filter(|m| m.sync) {

            if let Err(e) = watcher.watch(&m.local, RecursiveMode::Recursive) {

                active.index.invalidate();

                if let Some(state) = weak.upgrade() {

                    state.projects.watch_error(&root, &format!("{e}"));
                }

                return;
            }
        }

        let mut dirty = true;

        let mut force = true;

        let mut logged = None;

        loop {

            tokio::select! {
                _=tokio::time::sleep(Duration::from_secs(1))=>{},
                Some(_)=rx.recv()=>{
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let _=rx.try_recv();
                    dirty=true;
                }
            }

            let Some(state) = weak.upgrade() else {

                break;
            };

            let Some(current) = state.projects.session(&root).filter(|s| s.epoch == active.epoch) else {

                break;
            };

            if !dirty {

                continue;
            }

            if !force && current.index.changes_confirmed(current.batch) {

                dirty = false;

                continue;
            }

            let request = Request {
                root: active.project.root.to_string_lossy().into_owned(),
                epoch: active.epoch.clone(),
                ..Request::new("watch", json!({"notification":!force}))
            };

            let result = state
                .project_op(&request, mpsc::channel(1).0, CancellationToken::new())
                .await;

            match result {
                Ok(_) => {

                    dirty = false;

                    force = false;

                    logged = None;

                    state.projects.watch_error(&root, "");
                },
                Err(e) => {

                    force = true;

                    let message = format!("{e:#}");

                    state.projects.watch_error(&root, &message);

                    if logged.as_ref() != Some(&message) {

                        let _ = storage::audit(&state.home, &format!("{} sync blocked", active.epoch));

                        logged = Some(message);
                    }

                    if active.project.mapping.iter().any(|m| m.sync && !m.local.is_dir()) {

                        break;
                    }

                    tokio::time::sleep(Duration::from_secs(2)).await;
                },
            }
        }

        drop(watcher);
    }
}
