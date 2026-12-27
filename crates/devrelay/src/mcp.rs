use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use relay_core::Request;
use relay_core::config::project_root;
use relay_core::error::Fault;
use rmcp::model::{
    CallToolRequestParams,
    CallToolResponse,
    CallToolResult,
    ListToolsResult,
    PaginatedRequestParams,
    ServerCapabilities,
    ServerConfig,
    Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};

use crate::catalog::{Definition, catalog};
use crate::ipc;

const TAIL: usize = 256 * 1024;

#[derive(Default)]

struct Capture {
    bytes: usize,
    tail:  Vec<u8>,
}

impl Capture {
    fn push(&mut self, chunk: &[u8]) {

        self.bytes += chunk.len();

        if chunk.len() >= TAIL {

            self.tail.clear();

            self.tail.extend_from_slice(&chunk[chunk.len() - TAIL..]);
        } else {

            let discard = (self.tail.len() + chunk.len()).saturating_sub(TAIL);

            self.tail.drain(..discard);

            self.tail.extend_from_slice(chunk);
        }
    }

    fn append(self, out: &mut Value, key: &str) {

        let mut data = self.tail.as_slice();

        if self.bytes > TAIL {

            while data.first().is_some_and(|b| b & 0xC0 == 0x80) {

                data = &data[1..];
            }
        }

        let text = String::from_utf8_lossy(data);

        out[format!("{key}_bytes")] = json!(self.bytes);

        out[format!("{key}_truncated")] = json!(self.bytes > data.len());

        out[format!("{key}_encoding_error")] = json!(matches!(text, std::borrow::Cow::Owned(_)));

        out[key] = json!(text);
    }
}

struct Frontend {
    home:  PathBuf,
    tools: BTreeMap<&'static str, Definition>,
}

impl Frontend {
    async fn perform(&self, request: &Request, context: &RequestContext<RoleServer>) -> Result<CallToolResult> {

        let mut stdout = Capture::default();

        let mut stderr = Capture::default();

        let mut result = tokio::select! {
            biased;
            _=context.ct.cancelled()=>return Err(Fault::new("CANCELLED","mcp","已取消请求").into()),
            value=ipc::invoke(&self.home,request,|stream,data|{
                if stream=="stdout"{stdout.push(data);}else{stderr.push(data);}
                Ok(())
            })=>value?,
        };

        if matches!(
            request.op.as_str(),
            "call_tool" | "read_image" | "capture_screen" | "capture_window"
        ) {

            return Ok(serde_json::from_value(result)?);
        }

        if request.op == "run" {

            stdout.append(&mut result, "stdout");

            stderr.append(&mut result, "stderr");

            if result["exit_code"] != 0 {

                return Ok(CallToolResult::structured_error(result));
            }
        }

        Ok(CallToolResult::structured(result))
    }
}

fn request(name: &str, mut args: Value) -> Result<Request> {

    let op = match name {
        "begin_test" => "start",
        "end_test" if args.get("if_epoch").is_some() || args["if_idle"] == true => "stop_if",
        "end_test" => "stop",
        "get_status" => "status",
        other => other,
    };

    let obj = args.as_object_mut().unwrap();

    let mut req = Request::new(op, Value::Null);

    if let Some(Value::String(root)) = obj.remove("project_root") {

        ensure!(Path::new(&root).is_absolute(), "project_root 必须为绝对目录");

        req.root = project_root(Path::new(&root), true)?.to_string_lossy().into_owned();
    }

    if let Some(Value::String(name)) = obj.remove("device") {

        req.device = name;
    }

    req.args = args;

    Ok(req)
}

impl ServerHandler for Frontend {
    fn get_info(&self) -> ServerConfig {

        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new("DevRelay", relay_core::VERSION))
            .with_instructions(
                "DevRelay 只在用户明确指定笔记本测试时使用。默认开发保持本机，远程失败不得回退为本机执行。",
            )
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {

        self.tools.get(name).map(|item| item.tool.clone())
    }

    async fn list_tools(
        &self,
        _params: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {

        Ok(ListToolsResult::with_all_items(
            self.tools.values().map(|v| v.tool.clone()).collect(),
        ))
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {

        let invalid = |msg: String| ErrorData::invalid_params(msg, None);

        let definition = self
            .tools
            .get(params.name.as_ref())
            .ok_or_else(|| invalid(format!("未知工具 {}", params.name)))?;

        let args = Value::Object(params.arguments.unwrap_or_default());

        definition
            .validator
            .validate(&args)
            .map_err(|e| invalid(e.to_string()))?;

        let req = request(&params.name, args).map_err(|e| invalid(e.to_string()))?;

        let result = match self.perform(&req, &ctx).await {
            Ok(value) => value,
            Err(e) => CallToolResult::structured_error(json!({"error":Fault::wrap(&e,"MCP_ERROR","mcp",&req.id)})),
        };

        Ok(result.into())
    }
}

pub async fn serve(home: PathBuf) -> Result<()> {

    let service = Frontend {
        home,
        tools: catalog()?,
    }
    .serve(rmcp::transport::stdio())
    .await?;

    service.waiting().await?;

    Ok(())
}

#[cfg(test)]
#[path = "tests/mcp.rs"]
mod tests;
