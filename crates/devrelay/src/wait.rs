use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use relay_core::config::key;
use relay_core::error::Fault;
use relay_core::{Request, new_id};
use relay_protocol::Frame;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::controller::Controller;

const MAX_WAITS: u32 = 120;

// 仅接受当前工具给出的 wait。服务器、项目、会话和外层选项均由原请求指定。
fn advance(request: &mut Request, result: &Value) -> bool {

    if result["isError"] == true {

        return false;
    }

    let mut body = &result["structuredContent"];

    if body.is_null()
        && let Some([item]) = result["content"].as_array().map(Vec::as_slice)
        && item["type"] == "text"
    {

        body = &item["text"];
    }

    let parsed;

    if let Some(text) = body.as_str() {

        let Ok(json) = serde_json::from_str::<Value>(text) else {

            return false;
        };

        parsed = json;

        body = &parsed;
    }

    let alert = &body["alert"];

    let next = &body["next"];

    if body["status"] != "pending"
        || body["outcome"] == "unknown"
        || !body["error"].is_null()
        || !alert.is_null()
            && (alert["blocking"] != false
                || alert["system"] != "available"
                || !alert["guidance"].is_null() && alert["guidance"] != "continue")
        || next["kind"] != "call"
        || next["tool"] != request.args["tool"]
        || !next["server"].is_null() && next["server"] != request.args["server"]
        || next["arguments"]["action"] != "wait"
    {

        return false;
    }

    request.id = new_id();

    request.args["arguments"] = next["arguments"].clone();

    true
}

pub async fn call(
    controller: &Controller,
    req: &Request,
    output: mpsc::Sender<Frame>,
    cancel: CancellationToken,
) -> Result<Value> {

    if req.args["wait"] != true {

        ensure!(req.args.get("timeout_s").is_none(), "timeout_s 仅用于 wait=true 的等待");

        return controller.project_op(req, output, cancel).await;
    }

    let seconds = req
        .args
        .get("timeout_s")
        .map_or(Some(180), Value::as_u64)
        .filter(|s| (1..=3600).contains(s))
        .ok_or_else(|| Fault::new("INVALID_ARGUMENT", "mcp.wait", "等待时限应为 1 至 3600 秒"))?;

    let mut request = req.clone();

    let session = controller
        .projects
        .session(&key(Path::new(&req.root)))
        .ok_or_else(|| Fault::new("NO_ACTIVE_TEST", "session", "请先运行 devrelay start"))?;

    ensure!(
        req.epoch.is_empty() || req.epoch == session.epoch,
        Fault::new("STALE_SESSION", "mcp.wait", "已切换到其他会话")
    );

    request.epoch = session.epoch;

    let _in_flight = session.pending.read().await;

    let mut result = controller.project_op(&request, output.clone(), cancel.clone()).await?;

    let deadline = Instant::now() + Duration::from_secs(seconds);

    let mut attempts = 0;

    let reason = loop {

        if !advance(&mut request, &result) {

            return Ok(result);
        }

        if attempts == MAX_WAITS {

            break "limit";
        }

        if attempts > 0 {

            tokio::select! {
                _ = cancel.cancelled() => return Err(Fault::new("CANCELLED","mcp.wait","已取消等待").into()),
                _ = sleep(Duration::from_millis(150)) => {},
            }
        }

        if Instant::now() >= deadline {

            break "timeout";
        }

        attempts += 1;

        let step = cancel.child_token();

        let poll = controller.project_op(&request, output.clone(), step.clone());

        tokio::pin!(poll);

        match timeout_at(deadline, &mut poll).await {
            Ok(reply) => result = reply?,
            Err(_) => {

                step.cancel();

                // 让已有的取消路径把这次 wait 的请求号传给执行端。
                let _ = timeout(Duration::from_secs(1), poll).await;

                break "timeout";
            },
        }
    };

    result["_meta"]["devrelay/wait"] = json!({"reason":reason,"attempts":attempts});

    Ok(result)
}

#[cfg(test)]
#[path = "tests/wait.rs"]
mod tests;
