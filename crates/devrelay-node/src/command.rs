use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject};
use relay_core::Run;
use relay_core::error::{Fault, Stage};
use relay_protocol::{Frame, Output};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

async fn pump(mut stream: impl AsyncRead+Unpin, kind: &'static str, tx: Option<Output>) -> Result<Vec<u8>> {

    let mut buf = vec![0; 32 * 1024];

    let mut tail = Vec::new();

    loop {

        let n = stream.read(&mut buf).await?;

        if n == 0 {

            return Ok(tail);
        }

        if let Some(out) = &tx {

            if !out.is_closed() {

                let _ = out.send(Ok(Frame::bytes(kind, buf[..n].to_vec()))).await;
            }
        } else if kind == "stderr" {

            tail.extend_from_slice(&buf[..n]);

            if tail.len() > 8192 {

                tail.drain(..tail.len() - 8192);
            }
        }
    }
}

pub async fn execute(run: &Run, dir: &Path, tx: Option<&Output>, cancel: &CancellationToken) -> Result<Value> {

    run.validate()?;

    ensure!(!cancel.is_cancelled(), Fault::new("CANCELLED", "spawn", "已取消"));

    let mut command = CommandWrap::with_new(&run.program, |cmd| {

        cmd.args(&run.args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });

    command.wrap(CreationFlags(CREATE_NO_WINDOW)).wrap(JobObject);

    let mut child = command
        .spawn()
        .with_context(|| format!("启动 {} 失败", run.program))
        .stage("SPAWN_FAILED", "spawn")?;

    let begin = Instant::now();

    let mut readers = JoinSet::new();

    readers.spawn(pump(
        child.stdout().take().context("没有 stdout")?,
        "stdout",
        tx.cloned(),
    ));

    readers.spawn(pump(
        child.stderr().take().context("没有 stderr")?,
        "stderr",
        tx.cloned(),
    ));

    let deadline = async {

        match run.timeout_s {
            Some(s) => tokio::time::sleep(Duration::from_secs(s)).await,
            None => std::future::pending().await,
        }
    };

    // 正常结束只等启动器。取消或超时才终止本次作业中的整棵进程树。
    let status = tokio::select! {
        biased;
        value=child.inner_mut().wait()=>Ok(value?),
        _=cancel.cancelled()=>Err(Fault::new("CANCELLED","run","远程命令已取消")),
        _=deadline=>Err(Fault::new("TIMEOUT","run","远程命令超时")),
    };

    let status = match status {
        Ok(s) => s,
        Err(fault) => {
            if let Some(s) = child.inner_mut().try_wait()? {

                s
            } else {

                child.start_kill().stage("OUTCOME_UNKNOWN", "run.cancel")?;

                timeout(Duration::from_secs(5), child.wait())
                    .await
                    .stage("OUTCOME_UNKNOWN", "run.cancel")??;

                return Err(fault.into());
            }
        },
    };

    let mut stderr = Vec::new();

    let drain = async {

        while let Some(result) = readers.join_next().await {

            stderr.extend_from_slice(&result??);
        }

        Ok::<_, anyhow::Error>(())
    };

    let complete = match timeout(Duration::from_secs(3), drain).await {
        Ok(r) => {

            r?;

            true
        },
        Err(_) => false,
    };

    let exit = status.code().context("子进程没有退出码")?;

    if tx.is_none() && exit != 0 {

        let mut detail = format!("脚本退出码 {exit}");

        let output = String::from_utf8_lossy(&stderr);

        if !output.trim().is_empty() {

            detail.push_str(&format!("，{}", output.trim()));
        }

        return Err(Fault::new("HOOK_FAILED", "hook", detail).into());
    }

    Ok(json!({"kind":"exit","exit_code":exit,"duration_ms":begin.elapsed().as_millis(),"output_complete":complete}))
}

pub async fn hook(script: &Option<std::path::PathBuf>, cwd: &Path, cancel: &CancellationToken) -> Result<()> {

    if let Some(file) = script {

        let run = Run {
            program:   "pwsh.exe".into(),
            args:      vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-File".into(),
                file.to_string_lossy().into_owned(),
            ],
            timeout_s: None,
            map_paths: None,
        };

        execute(&run, cwd, None, cancel).await?;
    }

    Ok(())
}
