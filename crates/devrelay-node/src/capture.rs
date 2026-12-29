use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use relay_core::Request;
use relay_windows::desktop::Capturer;
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::time::timeout;

#[cfg(test)]
#[path = "tests/capture.rs"]
mod tests;

const LIMIT: Duration = Duration::from_secs(6);

struct Job {
    window:  Option<String>,
    display: Option<String>,
    reply:   oneshot::Sender<Result<Value>>,
    permit:  OwnedSemaphorePermit,
}

struct Worker {
    jobs:     mpsc::Sender<Job>,
    finished: oneshot::Receiver<()>,
}

pub struct Capture {
    worker: Mutex<Option<Worker>>,
    slot:   Arc<Semaphore>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            worker: Mutex::default(),
            slot:   Arc::new(Semaphore::new(1)),
        }
    }
}

impl Worker {
    fn start() -> Result<Self> {
        let (jobs, mut incoming) = mpsc::channel::<Job>(1);
        let (done, finished) = oneshot::channel();

        thread::Builder::new().name("capture".into()).spawn(move || {
            let capturer = Capturer::default();

            while let Some(job) = incoming.blocking_recv() {
                if job.reply.is_closed() {
                    continue;
                }

                let result = capturer.capture(job.window.as_deref(), job.display.as_deref());

                drop(job.permit);
                let _ = job.reply.send(result);
            }

            drop(capturer);
            let _ = done.send(());
        })?;

        Ok(Self { jobs, finished })
    }
}

impl Capture {
    pub async fn run(&self, request: &Request) -> Result<Value> {
        let (window, display) = match request.op.as_str() {
            "capture_window" => (Some(request.arg("window_id")?.to_owned()), None),
            "capture_screen" => (None, request.args["display_id"].as_str().map(str::to_owned)),
            _ => bail!("不支持的捕获操作"),
        };

        let (reply, result) = oneshot::channel();

        {
            let mut worker = self.worker.lock().unwrap();

            // 请求超时或取消后，仍由截图线程在原生调用返回时释放名额。
            ensure!(!self.slot.is_closed(), "截图线程已关闭");
            let permit = self.slot.clone().try_acquire_owned().context("上次捕获尚未结束")?;
            let worker = match &*worker {
                Some(worker) => worker,
                None => worker.insert(Worker::start()?),
            };

            worker
                .jobs
                .try_send(Job {
                    window,
                    display,
                    reply,
                    permit,
                })
                .map_err(|_| anyhow!("截图线程已退出"))?;
        }

        timeout(LIMIT, result)
            .await
            .context("窗口未能及时完成捕获")?
            .context("截图线程异常退出")?
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.slot.close();

        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            drop(worker.jobs);
            timeout(LIMIT, worker.finished)
                .await
                .context("等待截图线程退出超时")?
                .context("截图线程异常退出")?;
        }

        Ok(())
    }
}
