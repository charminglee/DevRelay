use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use relay_core::config::{Project, resolve, under};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, new_id};
use relay_windows::desktop;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::capture::Capture;

#[cfg(test)]
#[path = "tests/recording.rs"]
mod tests;

const LIMIT: Duration = Duration::from_secs(15);

struct Options {
    window:   Option<String>,
    display:  Option<String>,
    fps:      u32,
    duration: Duration,
}

impl Options {
    fn parse(r: &Request) -> Result<Self> {
        let (window, display) = match (r.args.get("window_id"), r.args.get("display_id")) {
            (Some(Value::String(id)), None) if !id.trim().is_empty() => (Some(id.clone()), None),
            (None, Some(Value::String(id))) if !id.trim().is_empty() => (None, Some(id.clone())),
            _ => bail!("必须且只能指定一个 window_id 或 display_id"),
        };
        let number = |key: &str, default: u64, max: u64| -> Result<u64> {
            match r.args.get(key) {
                None => Ok(default),
                Some(value) => value
                    .as_u64()
                    .filter(|n| (1..=max).contains(n))
                    .with_context(|| format!("{key} 必须是 1 到 {max} 之间的整数")),
            }
        };

        Ok(Self {
            window,
            display,
            fps: number("fps", 15, 30)? as u32,
            duration: Duration::from_secs(number("duration_s", 60, 600)?),
        })
    }
}

fn destination(project: &Project, home: &Path, id: &str) -> Result<PathBuf> {
    let root = resolve(&project.test.remote_workdir, None)?;
    let path = root.join(".tmp").join(format!("recording-{id}.mp4"));
    ensure!(under(&path, home).is_none(), "禁止将录屏写入 DevRelay 状态目录");
    for mapping in project.mapping.iter().filter(|m| m.sync) {
        ensure!(
            under(&path, &mapping.remote).is_none() && under(&mapping.remote, &path).is_none(),
            "录屏目标与同步映射 {} 重叠，请将远程工作目录的 .tmp 留在映射外",
            mapping.name
        );
    }
    Ok(path)
}

fn active(value: &Value) -> bool {
    matches!(value["state"].as_str(), Some("starting" | "recording"))
}

fn outcome(value: &Value) -> Result<Value> {
    if let Some(error) = value["error"].as_str() {
        bail!(Fault::new("RECORDING_FAILED", "recording", error));
    }
    Ok(value.clone())
}

struct Handle {
    stop:   mpsc::Sender<()>,
    status: watch::Receiver<Value>,
}

#[derive(Default)]
pub struct Recording(Mutex<Option<Handle>>);

impl Recording {
    pub fn active(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|h| active(&h.status.borrow()))
    }

    pub fn status(&self) -> Value {
        match self.0.lock().unwrap().as_ref() {
            Some(h) => h.status.borrow().clone(),
            None => json!({"state":"idle"}),
        }
    }

    pub async fn start(
        &self,
        capture: &Capture,
        project: &Project,
        home: &Path,
        r: &Request,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let options = Options::parse(r).stage("INVALID_ARGUMENT", "recording")?;
        let id = new_id();
        let path = destination(project, home, &id).stage("INVALID_ARGUMENT", "recording")?;
        let (stop, signal) = mpsc::channel();
        let (progress, mut status) = watch::channel(json!({
            "state":"starting","recording_id":id,"remote_path":path,"fps":options.fps,
            "duration_s":options.duration.as_secs(),"frames":0,"duration_ms":0,
            "window_id":options.window,"display_id":options.display,
        }));
        let updates = progress.clone();
        let job = move || {
            let _dirs = relay_sync::pin(path.parent().context("录屏文件缺少父目录")?, true)?;
            desktop::record(
                options.window.as_deref(),
                options.display.as_deref(),
                &path,
                options.fps,
                options.duration,
                signal,
                move |width, height, frames, duration_ms| {
                    updates.send_modify(|v| {
                        v["state"] = json!("recording");
                        v["width"] = json!(width);
                        v["height"] = json!(height);
                        v["frames"] = json!(frames);
                        v["duration_ms"] = json!(duration_ms);
                    });
                },
            )
        };

        let worker = {
            let mut current = self.0.lock().unwrap();
            ensure!(
                !cancel.is_cancelled(),
                Fault::new("CANCELLED", "recording", "已取消启动录屏")
            );
            let worker = capture.spawn(job)?;
            *current = Some(Handle {
                stop:   stop.clone(),
                status: status.clone(),
            });
            worker
        };

        tokio::spawn(async move {
            let result = worker
                .await
                .context("录屏任务异常退出")
                .and_then(|r| r)
                .and_then(|value| match value {
                    Value::Object(summary) => Ok(summary),
                    _ => bail!("录屏结果无效"),
                });
            progress.send_modify(|v| match result {
                Ok(summary) => {
                    v.as_object_mut().unwrap().extend(summary);
                    v["state"] = json!("stopped");
                },
                Err(error) => {
                    v["state"] = json!("failed");
                    v["error"] = json!(format!("{error:#}"));
                    v["remote_path"] = Value::Null;
                },
            });
        });

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = stop.send(());
                bail!(Fault::new("CANCELLED", "recording", "已取消启动录屏"));
            },
            _ = tokio::time::sleep(LIMIT) => {
                let _ = stop.send(());
                bail!(Fault::new("TIMEOUT", "recording", "等待录屏首帧超时，已请求停止"));
            },
            ready = status.wait_for(|v| v["state"] != "starting") => {
                let value = ready.stage("RECORDING_FAILED", "recording")?;
                outcome(&value)
            },
        }
    }

    pub async fn stop(&self, expected: Option<&str>) -> Result<Value> {
        let mut status = {
            let current = self.0.lock().unwrap();
            if let Some(id) = expected {
                ensure!(
                    current
                        .as_ref()
                        .is_some_and(|h| h.status.borrow()["recording_id"] == id),
                    Fault::new("STALE_RECORDING", "recording", "录屏标识已过期，请核对当前录屏状态")
                );
            }
            let Some(h) = current.as_ref() else {
                return Ok(json!({"state":"idle"}));
            };
            let _ = h.stop.send(());
            h.status.clone()
        };
        let value = timeout(LIMIT, status.wait_for(|v| !active(v)))
            .await
            .map_err(|_| Fault::new("TIMEOUT", "recording", "等待录屏保存超时，请再查询录屏状态"))?
            .stage("RECORDING_FAILED", "recording")?;
        outcome(&value)
    }
}
