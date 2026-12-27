use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::Result;
use relay_core::Request;
use relay_core::error::Fault;
use serde::Serialize;
use serde_json::{Value, json};

const WINDOW: usize = 1024;

#[derive(Default, Serialize)]

pub struct Timing {
    pub shared_sync: bool,
    manifest_reused: bool,
    pub downstream_ms: Option<u64>,
    pub queue_ms: u64,
    pub sync_ms: u64,
    pub forward_ms: u64,
    pub batch: u64,
    total_ms: u64,
    request_id: String,
    operation: String,
    error: Option<String>,
    error_stage: Option<String>,
    sync: BTreeMap<&'static str, u64>,
    command_ms: Option<u64>,
}

impl Timing {
    pub fn synced(&mut self, summary: &Value) {

        self.manifest_reused = summary["manifest_reused"] == true;

        self.batch = summary["batch"].as_u64().unwrap_or(self.batch);

        for field in [
            "source_scan_ms",
            "target_scan_ms",
            "verification_ms",
            "transfer_ms",
            "commit_ms",
            "manifest_bytes",
            "source_hashed",
            "source_reused",
            "target_hashed",
            "target_reused",
            "bytes",
            "files",
            "deletions",
        ] {

            if let Some(n) = summary[field].as_u64() {

                *self.sync.entry(field).or_default() += n;
            }
        }
    }
}

#[derive(Default, Serialize)]

struct Counts {
    calls:    u64,
    failures: u64,
    total_ms: u64,
    sync_ms:  u64,
    bytes:    u64,
}

impl Counts {
    fn add(&mut self, sample: &Timing) {

        self.calls += 1;

        self.failures += u64::from(sample.error.is_some());

        self.total_ms += sample.total_ms;

        self.sync_ms += sample.sync_ms;

        self.bytes += sample.sync.get("bytes").copied().unwrap_or_default();
    }
}

#[derive(Default)]

struct Session {
    epoch:      String,
    totals:     Counts,
    operations: BTreeMap<String, Counts>,
    samples:    VecDeque<Timing>,
}

#[derive(Default)]

pub struct Statistics(Mutex<BTreeMap<String, Session>>);

impl Statistics {
    pub fn record(&self, root: &str, epoch: &str, sample: Timing) {

        let mut sessions = self.0.lock().unwrap();

        let state = sessions.entry(root.to_owned()).or_default();

        if state.epoch != epoch {

            if !state.epoch.is_empty() && sample.operation != "start" {

                return;
            }

            *state = Session {
                epoch: epoch.to_owned(),
                ..Default::default()
            };
        }

        state.totals.add(&sample);

        state
            .operations
            .entry(sample.operation.clone())
            .or_default()
            .add(&sample);

        if state.samples.len() == WINDOW {

            state.samples.pop_front();
        }

        state.samples.push_back(sample);
    }

    pub fn report(&self, root: &str) -> Result<Value> {

        let sessions = self.0.lock().unwrap();

        let state = sessions
            .get(root)
            .ok_or_else(|| Fault::new("NO_ACTIVE_TEST", "stats", "当前控制进程尚无该项目的测试记录"))?;

        let mut times = state.samples.iter().map(|s| s.total_ms).collect::<Vec<_>>();

        times.sort_unstable();

        let percentile = |percent: usize| times[(times.len() * percent).div_ceil(100) - 1];

        let mut result = serde_json::to_value(&state.totals)?;

        result["epoch"] = json!(state.epoch);

        result["mean_ms"] = json!(state.totals.total_ms as f64 / state.totals.calls as f64);

        result["p50_ms"] = json!(percentile(50));

        result["p95_ms"] = json!(percentile(95));

        result["window"] = json!(times.len());

        result["by_operation"] = json!(state.operations);

        result["recent"] = json!(state.samples.iter().rev().take(32).collect::<Vec<_>>());

        Ok(result)
    }
}

impl Timing {
    pub fn finish(mut self, req: &Request, start: Instant, result: &Result<Value>) -> Self {

        self.total_ms = start.elapsed().as_millis() as u64;

        self.request_id = req.id.clone();

        self.operation = req.op.clone();

        if req.op == "call_tool" {

            let server = req.args["server"].as_str().unwrap_or_default();

            let tool = req.args["tool"].as_str().unwrap_or_default();

            self.operation = format!("call_tool {server:.80}.{tool:.80}");
        }

        match result {
            Err(e) => {

                let fault = e.downcast_ref::<Fault>();

                self.error = Some(fault.map_or("ERROR", |f| f.code.as_str()).to_owned());

                self.error_stage = fault.map(|f| f.stage.clone());
            },
            Ok(v) if req.op == "run" => {

                self.command_ms = v["duration_ms"].as_u64();

                if v["exit_code"] != 0 {

                    self.error = Some("NONZERO_EXIT".into());
                }
            },
            Ok(v) if v["isError"] == true => self.error = Some("TOOL_ERROR".into()),
            Ok(v) if req.op == "verify" && v["ok"] == false => self.error = Some("MISMATCH".into()),
            _ => {},
        }

        self
    }
}

#[cfg(test)]
#[path = "tests/stats.rs"]
mod tests;
