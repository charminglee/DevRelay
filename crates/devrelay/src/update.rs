use std::fs::File;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use relay_core::Request;
use relay_core::error::{Fault, Stage};
use relay_protocol::update::{MAINTENANCE, MANIFEST, MAX_NODE, Manifest, NAME, read_limited};
use relay_protocol::{CHUNK, Exchange, Frame, call};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::controller::Controller;

fn package(path: &Path) -> Result<(Manifest, Vec<u8>)> {

    let (manifest, bytes): (Manifest, _) = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {

        let mut archive = ZipArchive::new(File::open(path)?)?;

        let metadata = read_limited(archive.by_name(MANIFEST)?, 65536)?;

        let data = read_limited(archive.by_name(NAME)?, MAX_NODE)?;

        (serde_json::from_slice(&metadata)?, data)
    } else {

        let dir = if path.is_dir() {

            path
        } else {

            path.parent().context("缺少包路径")?
        };

        let manifest = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {

            path.to_owned()
        } else {

            dir.join(MANIFEST)
        };

        let exe = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {

            path.to_owned()
        } else {

            ensure!(
                path == dir || manifest == path,
                "请指定发行目录、ZIP、执行端程序或更新清单"
            );

            dir.join(NAME)
        };

        let bytes = read_limited(
            File::open(&exe).with_context(|| format!("读取 {}", exe.display()))?,
            MAX_NODE,
        )?;

        // 显式指定或随程序提供的旧版清单仍须通过校验。
        let manifest = if manifest == path || manifest.try_exists()? {

            serde_json::from_slice(&read_limited(File::open(&manifest)?, 65536)?)?
        } else {

            Manifest::from_executable(&bytes)?
        };

        (manifest, bytes)
    };

    manifest.verify(&bytes)?;

    Ok((manifest, bytes))
}

impl Controller {
    pub async fn update(&self, req: &Request, cancel: CancellationToken) -> Result<Value> {

        let (name, device) = self.device(&req.device)?;

        let path = std::path::PathBuf::from(req.arg("package")?);

        let (manifest, bytes) = tokio::task::spawn_blocking(move || package(&path))
            .await?
            .stage("INVALID_PACKAGE", "update.verify")?;

        let channel = self
            .channel(&name, &device)
            .await
            .stage("UNAVAILABLE", "update.connect")?;

        let info = call(channel.clone(), &Request::new("update_status", json!({}))).await?;

        ensure!(
            info["maintenance"] == MAINTENANCE && info["target"] == manifest.target,
            "执行端不支持本次更新"
        );

        if info["sha256"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(&manifest.sha256))
        {

            return Ok(json!({"state":"unchanged","version":info["version"],"sha256":info["sha256"]}));
        }

        let mut request = Request::new("update", serde_json::to_value(&manifest)?);

        request.id = req.id.clone();

        let mut link = Exchange::open(channel, &request).await?;

        let ready = timeout(Duration::from_secs(12), link.result()).await??;

        ensure!(ready["state"] == "receiving", "执行端未进入更新模式");

        for chunk in bytes.chunks(CHUNK) {

            tokio::select! {
                _=cancel.cancelled()=>return Err(Fault::new("CANCELLED","update.upload","更新上传已取消").into()),
                sent=timeout(Duration::from_secs(20),link.send.send(Frame::bytes("chunk",chunk.to_vec())))=>sent??,
            }
        }

        drop(bytes);

        ensure!(
            !cancel.is_cancelled(),
            Fault::new("CANCELLED", "update.upload", "更新已取消")
        );

        link.send
            .send(Frame::bytes("commit", Vec::new()))
            .await
            .stage("OUTCOME_UNKNOWN", "update.submit")?;

        let result = timeout(Duration::from_secs(25), link.result()).await;

        if let Ok(Err(e)) = result
            && e.downcast_ref::<Fault>().is_some()
        {

            return Err(e);
        }

        drop(link);

        let until = Instant::now() + Duration::from_secs(80);

        while Instant::now() < until {

            sleep(Duration::from_millis(750)).await;

            let reconnect = async {

                let ch = self.channel(&name, &device).await?;

                call(ch, &Request::new("update_status", json!({}))).await
            };

            let Ok(Ok(info)) = timeout(Duration::from_secs(9), reconnect).await else {

                continue;
            };

            let status = &info["last_update"];

            if status["id"] != request.id {

                continue;
            }

            match status["state"].as_str() {
                Some("succeeded") => {

                    ensure!(
                        info["version"] == manifest.version
                            && info["sha256"]
                                .as_str()
                                .is_some_and(|s| s.eq_ignore_ascii_case(&manifest.sha256)),
                        Fault::new("OUTCOME_UNKNOWN", "update.confirm", "升级后程序或版本不一致")
                    );

                    return Ok(status.clone());
                },
                Some("rolled_back" | "rollback_failed" | "failed") => {

                    let mut fault = Fault::new(
                        "UPDATE_FAILED",
                        "update.restart",
                        format!(
                            "{} ({})",
                            status["message"].as_str().unwrap_or("更新失败"),
                            status["state"].as_str().unwrap_or("unknown")
                        ),
                    );

                    fault.details = Some(Box::new(status.clone()));

                    return Err(fault.into());
                },
                _ => {},
            }
        }

        Err(Fault::new(
            "OUTCOME_UNKNOWN",
            "update.confirm",
            format!("未确认更新 {} 的最终状态，请先查询 status，勿重复推送", request.id),
        )
        .into())
    }
}
