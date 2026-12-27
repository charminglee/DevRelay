use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
use relay_core::config::{Project, key};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, storage};
use relay_protocol::{CHUNK, Exchange, Frame, MAX_RESULT};
use relay_sync::{Manifest, Plans};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

use crate::controller::Controller;
use crate::session::Active;

async fn scan(project: Project) -> Result<Manifest> {

    tokio::task::spawn_blocking(move || relay_sync::source(&project))
        .await?
        .stage("SYNC_BLOCKED", "sync.scan")
}

async fn transmit(project: &Project, channel: Channel, r: &Request, cancel: &CancellationToken) -> Result<Value> {

    let data = scan(project.clone()).await?;

    let bytes = serde_json::to_vec(&data)?;

    ensure!(bytes.len() <= MAX_RESULT, "清单超过 32 MiB，请缩小映射范围");

    let mut rpc = Exchange::open(channel, r).await?;

    let mut chunks = bytes.chunks(CHUNK).peekable();

    while let Some(chunk) = chunks.next() {

        let kind = if chunks.peek().is_some() { "part" } else { "result" };

        rpc.send.send(Frame::bytes(kind, chunk.to_vec())).await?;
    }

    let plan = rpc.result().await?;

    if r.op == "preview" {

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

    if scan(project.clone()).await? != data {

        return Err(Fault::new("SYNC_UNSTABLE", "sync.verify", "扫描期间源文件发生变化").into());
    }

    ensure!(!cancel.is_cancelled(), Fault::new("CANCELLED", "sync", "已取消同步"));

    rpc.send.send(Frame::bytes("commit", Vec::new())).await?;

    rpc.result().await
}

impl Controller {
    pub async fn preview(&self, request: &Request) -> Result<Value> {

        let path = Path::new(&request.root);

        let (project, channel) = if let Some(active) = self.projects.session(&key(path)) {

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

        let r = Request::new("preview", serde_json::to_value(&project)?);

        transmit(&project, channel, &r, &CancellationToken::new())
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

        for attempt in 1..=3 {

            let r = active.request("sync", json!({"manual":manual}));

            let result = tokio::select! {
                _=cancel.cancelled()=>return Err(Fault::new("CANCELLED","sync","已取消同步").into()),
                result=transmit(&active.project,channel.clone(),&r,cancel)=>result.stage("SYNC_BLOCKED","sync"),
            };

            match result {
                Ok(mut value) => {

                    value["duration_ms"] = json!(start.elapsed().as_millis());

                    let batch = value["batch"].as_u64().context("缺少同步确认")?;

                    if active.batch != batch {

                        active.batch = batch;

                        self.projects.save(&self.home, &r.root, Some(active))?;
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

        let Ok(mut watcher) = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if !event.is_ok_and(|e| e.kind.is_access()) {

                    let _ = tx.try_send(());
                }
            },
            Config::default().with_follow_symlinks(false),
        ) else {

            if let Some(state) = weak.upgrade() {

                state.projects.watch_error(&root, "无法启动文件监听");
            }

            return;
        };

        for m in active.project.mapping.iter().filter(|m| m.sync) {

            if let Err(e) = watcher.watch(&m.local, RecursiveMode::Recursive) {

                if let Some(state) = weak.upgrade() {

                    state.projects.watch_error(&root, &format!("{e}"));
                }

                return;
            }
        }

        let mut dirty = true;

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

            if !state.projects.session(&root).is_some_and(|s| s.epoch == active.epoch) {

                break;
            }

            if !dirty {

                continue;
            }

            let request = Request {
                root: active.project.root.to_string_lossy().into_owned(),
                epoch: active.epoch.clone(),
                ..Request::new("watch", json!({}))
            };

            let result = state
                .project_op(&request, mpsc::channel(1).0, CancellationToken::new())
                .await;

            match result {
                Ok(_) => {

                    dirty = false;

                    logged = None;

                    state.projects.watch_error(&root, "");
                },
                Err(e) => {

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
