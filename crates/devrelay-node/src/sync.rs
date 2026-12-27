use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use relay_core::Request;
use relay_core::config::Project;
use relay_core::error::{Fault, Stage as ErrorStage};
use relay_protocol::{CHUNK, Frame, Output, Parts, finish};
use relay_sync::{Manifest, Plan, Stage};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use tonic::Streaming;

use crate::service::Node;

async fn receive(input: &mut Streaming<Frame>, cancel: &CancellationToken) -> Result<Frame> {

    tokio::select! {
        _=cancel.cancelled()=>Err(Fault::new("CANCELLED","sync","同步已取消").into()),
        msg=tokio::time::timeout(Duration::from_secs(120),input.message())=>msg??.context("同步连接已中断"),
    }
}

async fn transfer(
    home: &Path,
    project: Project,
    input: &mut Streaming<Frame>,
    tx: &Output,
    cancel: &CancellationToken,
    preview: bool,
) -> Result<Value> {

    let mut parts = Parts::default();

    let source: Manifest = loop {

        if let Some(value) = parts.push(receive(input, cancel).await?)? {

            break serde_json::from_value(value)?;
        }
    };

    let state = home.to_owned();

    let (source, project, state, plans) = tokio::task::spawn_blocking(move || {

        let plans = relay_sync::plan(&project, &source, &state)?;

        Ok::<_, anyhow::Error>((source, project, state, plans))
    })
    .await??;

    let summary = relay_sync::summary(&plans, preview);

    if preview {

        return Ok(summary);
    }

    finish(tx, &serde_json::to_value(&plans)?).await?;

    let changed = plans.values().any(Plan::changed);

    let mut staging = if changed {

        Some(Stage::new(project, plans.clone())?)
    } else {

        None
    };

    if let Some(stage) = staging.as_mut() {

        for (name, delta) in &plans {

            for file in &delta.send {

                let mut dest = tokio::fs::File::from_std(stage.file(name)?);

                let mut remaining = file.size;

                while remaining > 0 {

                    let frame = receive(input, cancel).await?;

                    ensure!(
                        frame.kind == "chunk"
                            && !frame.data.is_empty()
                            && frame.data.len() <= CHUNK
                            && frame.data.len() as u64 <= remaining,
                        "文件块与清单不符"
                    );

                    dest.write_all(&frame.data).await?;

                    remaining -= frame.data.len() as u64;
                }

                dest.flush().await?;

                dest.sync_all().await?;
            }
        }
    }

    let confirm = receive(input, cancel).await?;

    ensure!(
        confirm.kind == "commit" && !tx.is_closed() && !cancel.is_cancelled(),
        "源文件变化或传输取消，本次不提交"
    );

    if let Some(stage) = staging {

        tokio::task::spawn_blocking(move || stage.commit(&source, &state)).await??;
    }

    Ok(summary)
}

impl Node {
    pub async fn sync(&self, peer: &str, r: &Request, input: &mut Streaming<Frame>, tx: &Output) -> Result<Value> {

        if r.op == "preview" {

            let project: Project = serde_json::from_value(r.args.clone())?;

            return transfer(&self.home, project, input, tx, &CancellationToken::new(), true)
                .await
                .stage("SYNC_BLOCKED", "preview");
        }

        let session = self.lookup(peer, r)?;

        let _gate = session.gate.lock().await;

        let action = session.enter(r, false, r.args["manual"] == true)?;

        let outcome = transfer(&self.home, session.project.clone(), input, tx, &action.cancel, false).await;

        let changed = outcome.as_ref().is_ok_and(|v| v["changed"] == true);

        let batch = session.synced(outcome.is_ok(), changed);

        let mut value = outcome.stage("SYNC_BLOCKED", "sync.commit")?;

        value["batch"] = json!(batch);

        Ok(value)
    }
}
