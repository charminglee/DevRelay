use anyhow::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{code} ({stage}) {message}")]

pub struct Fault {
    pub code:       String,
    pub stage:      String,
    pub message:    String,
    pub retryable:  bool,
    pub outcome:    String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details:    Option<Box<serde_json::Value>>,
}

impl Fault {
    pub fn new(code: &str, stage: &str, message: impl Into<String>) -> Self {

        Self {
            code:       code.into(),
            stage:      stage.into(),
            message:    message.into(),
            retryable:  matches!(code, "UNAVAILABLE" | "SYNC_BLOCKED" | "SYNC_UNSTABLE" | "BUSY"),
            outcome:    match code {
                "OUTCOME_UNKNOWN" => "unknown",
                "CANCELLED" | "TIMEOUT" | "HOOK_FAILED" | "COMMAND_FAILED" | "CLEANUP_FAILED" | "UPDATE_FAILED"
                | "MCP_PROTOCOL" => "failed",
                _ => "not_started",
            }
            .into(),
            request_id: String::new(),
            details:    None,
        }
    }

    pub fn wrap(error: &Error, code: &str, stage: &str, id: &str) -> Self {

        let mut fault = error
            .downcast_ref::<Self>()
            .cloned()
            .unwrap_or_else(|| Self::new(code, stage, format!("{error:#}")));

        if fault.request_id.is_empty() {

            fault.request_id = id.to_owned();
        }

        fault
    }

    pub fn exit_code(&self) -> i32 {

        match self.code.as_str() {
            "CONFIG" | "INVALID_ARGUMENT" | "INVALID_PACKAGE" => 2,
            "UNAVAILABLE" | "UNAUTHORIZED" | "IDENTITY_MISMATCH" | "INCOMPATIBLE" => 3,
            "NO_ACTIVE_TEST" | "STALE_SESSION" | "BUSY" | "SYNC_BLOCKED" | "SYNC_UNSTABLE" | "SESSION" => 4,
            "TIMEOUT" => 124,
            "CANCELLED" => 130,
            "OUTCOME_UNKNOWN" => 125,
            _ => 5,
        }
    }
}

pub trait Stage<T> {
    fn stage(self, code: &str, stage: &str) -> Result<T>;
}

impl<T, E: Into<Error>> Stage<T> for Result<T, E> {
    fn stage(self, code: &str, stage: &str) -> Result<T> {

        self.map_err(|e| Fault::wrap(&e.into(), code, stage, "").into())
    }
}
