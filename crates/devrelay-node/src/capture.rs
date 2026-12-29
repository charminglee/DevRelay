use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use relay_core::Request;
use relay_core::error::Fault;
use relay_windows::desktop;
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::timeout;

#[cfg(test)]
#[path = "tests/capture.rs"]
mod tests;

pub struct Capture(Arc<Semaphore>);

impl Default for Capture {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)))
    }
}

impl Capture {
    pub fn spawn(&self, task: impl FnOnce() -> Result<Value>+Send+'static) -> Result<JoinHandle<Result<Value>>> {
        let permit = self
            .0
            .clone()
            .try_acquire_owned()
            .map_err(|_| Fault::new("BUSY", "desktop", "已有截图或录屏正在执行"))?;
        // 即使等待方超时或取消，也要在原生调用返回后才释放名额。
        Ok(spawn_blocking(move || {
            let _permit = permit;
            task()
        }))
    }

    pub async fn run(&self, request: &Request) -> Result<Value> {
        let (window, display) = match request.op.as_str() {
            "capture_window" => (Some(request.arg("window_id")?.to_owned()), None),
            "capture_screen" if request.args.get("display_id").is_none() => (None, None),
            "capture_screen" => (None, Some(request.arg("display_id")?.to_owned())),
            _ => bail!("不支持的捕获操作"),
        };

        let task = self.spawn(move || desktop::capture(window.as_deref(), display.as_deref()))?;
        timeout(Duration::from_secs(6), task)
            .await
            .context("窗口未能及时完成捕获")?
            .context("截图任务异常退出")?
    }
}
