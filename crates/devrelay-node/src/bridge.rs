use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use relay_core::Request;
use relay_core::config::key;
use relay_core::error::{Fault, Stage};
use relay_protocol::MAX_RESULT;
use rmcp::model::{CallToolRequestParams, CallToolResponse, Tool};
use rmcp::service::{NotificationContext, RunningService, ServiceError};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Mutex as Gate;
use tokio::time::timeout;

use crate::config::{Config, Server};
use crate::page::paginate;
use crate::service::Node;
use crate::session::Session;
use crate::sse::Legacy;

#[derive(Default)]

struct Listener(AtomicBool);

impl ClientHandler for Listener {
    async fn on_tool_list_changed(&self, _ctx: NotificationContext<RoleClient>) {

        self.0.store(true, Ordering::Release);
    }
}

type Client = RunningService<RoleClient, Listener>;

async fn connect(config: &Server, cwd: &Path) -> Result<Client> {

    let listener = Listener::default();

    if config.transport == "stdio" {

        let mut command = Command::new(config.command.as_ref().context("stdio 缺少 command")?);

        command
            .current_dir(cwd)
            .args(&config.args)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

        let (transport, _) = TokioChildProcess::builder(command)
            .stderr(Stdio::null())
            .process_tree_cleanup(true)
            .max_line_length(MAX_RESULT)
            .spawn()?;

        return Ok(listener.serve(transport).await?);
    }

    let url = config.url.as_deref().context("HTTP 服务缺少地址")?;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .build()?;

    if config.transport == "sse" {

        return Ok(listener.serve(Legacy::connect(http, url).await?).await?);
    }

    let settings = StreamableHttpClientTransportConfig::with_uri(url.to_owned())
        .reinit_on_expired_session(false)
        .max_json_response_size(MAX_RESULT)
        .max_sse_event_size(MAX_RESULT);

    Ok(listener
        .serve(StreamableHttpClientTransport::with_client(http, settings))
        .await?)
}

struct Connection {
    config: Server,
    client: Arc<Client>,
    tools:  Arc<Vec<Tool>>,
}

impl Connection {
    async fn open(config: &Server, cwd: &Path) -> Result<Self> {

        let client = connect(config, cwd).await?;

        let tools = client.list_all_tools_with_max_pages(128).await?;

        Ok(Self {
            config: config.clone(),
            client: Arc::new(client),
            tools:  Arc::new(tools.items),
        })
    }

    async fn close(self) {

        if let Ok(service) = Arc::try_unwrap(self.client) {

            let _ = timeout(Duration::from_secs(4), service.cancel()).await;
        }
    }
}

#[derive(Default)]

struct Slot {
    connection: Option<Connection>,
    error:      Option<String>,
}

impl Slot {
    async fn ready(&mut self, config: &Server, cwd: &Path) -> Result<(Arc<Client>, Arc<Vec<Tool>>)> {

        if let Some(link) = self.connection.as_mut()
            && link.config == *config
            && !link.client.is_closed()
        {

            if !link.client.service().0.swap(false, Ordering::AcqRel) {

                return Ok((link.client.clone(), link.tools.clone()));
            }

            if let Ok(Ok(tools)) =
                timeout(Duration::from_secs(12), link.client.list_all_tools_with_max_pages(128)).await
            {

                link.tools = Arc::new(tools.items);

                return Ok((link.client.clone(), link.tools.clone()));
            }
        }

        if let Some(old) = self.connection.take() {

            old.close().await;
        }

        for attempt in 0..2 {

            if attempt > 0 {

                tokio::time::sleep(Duration::from_millis(200)).await;
            }

            let attempt = timeout(Duration::from_secs(15), Connection::open(config, cwd)).await;

            match attempt {
                Ok(Ok(link)) => {

                    let pair = (link.client.clone(), link.tools.clone());

                    self.connection = Some(link);

                    self.error = None;

                    return Ok(pair);
                },
                Ok(Err(e)) => {

                    let cause = if config.transport == "stdio" {

                        format!("{e:#}")
                    } else {

                        "无法初始化或读取 HTTP 服务的工具清单，请检查地址与服务状态".into()
                    };

                    self.error = Some(cause);
                },
                Err(_) => self.error = Some("初始化或枚举工具超时".into()),
            }
        }

        Err(Fault::new(
            "MCP_UNAVAILABLE",
            "mcp.connect",
            format!(
                "{} 重连失败，{}",
                config.name,
                self.error.as_deref().unwrap_or_default()
            ),
        )
        .into())
    }

    fn state(&self, config: &Server) -> Value {

        let status = match &self.connection {
            Some(link) if link.config != *config => "changed",
            Some(link) if !link.client.is_closed() => "connected",
            _ if self.error.is_some() => "failed",
            _ => "disconnected",
        };

        json!({"status":status,"last_error":self.error})
    }
}

#[derive(Default)]

pub struct Services(Mutex<BTreeMap<String, Arc<Gate<Slot>>>>);

impl Services {
    fn slot(&self, name: &str) -> Arc<Gate<Slot>> {

        self.0.lock().unwrap().entry(name.into()).or_default().clone()
    }

    pub async fn close(&self) {

        let slots = std::mem::take(&mut *self.0.lock().unwrap());

        for slot in slots.into_values() {

            if let Some(connection) = slot.lock().await.connection.take() {

                connection.close().await;
            }
        }
    }
}

impl Session {
    pub async fn downstream(&self, node: &Node, r: &Request) -> Result<Value> {

        let name = r.arg("server")?;

        let config = Config::load(&node.home)?
            .mcp
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Fault::new("MCP_NOT_REGISTERED", "mcp.config", format!("服务未注册 {name}")))?;

        let cached = matches!(r.op.as_str(), "list_tools" | "describe_tool") && r.args["cached_only"] == true;

        let gate = self.gate.lock().await;

        let action = self.enter(r, !cached, true)?;

        drop(gate);

        let slot = self.services.slot(name);

        let cwd = &self.project.test.remote_workdir;

        let (client, tools) = if cached {

            let Ok(guard) = slot.try_lock() else {

                return Ok(Value::Null);
            };

            let Some(link) = guard.connection.as_ref().filter(|c| {

                c.config == config && !c.client.is_closed() && !c.client.service().0.load(Ordering::Acquire)
            }) else {

                return Ok(Value::Null);
            };

            (link.client.clone(), link.tools.clone())
        } else {

            tokio::select! {
                biased;
                _=action.cancel.cancelled()=>return Err(Fault::new("CANCELLED","mcp.connect","已取消连接").into()),
                pair=async{slot.lock().await.ready(&config,cwd).await}=>pair?,
            }
        };

        if r.op == "list_tools" {

            return paginate(
                r,
                tools
                    .iter()
                    .map(|tool| json!({"name":tool.name,"description":tool.description})),
            );
        }

        let name = r.arg("tool")?;

        let tool = tools
            .iter()
            .find(|t| t.name == name)
            .ok_or_else(|| Fault::new("MCP_TOOL_NOT_FOUND", "mcp.describe", format!("下游未提供工具 {name}")))?;

        if r.op == "describe_tool" {

            return Ok(serde_json::to_value(tool)?);
        }

        let args = &r.args["arguments"];

        let schema = Value::Object(tool.input_schema.as_ref().clone());

        let validator = jsonschema::validator_for(&schema).stage("MCP_SCHEMA", "mcp.schema")?;

        if let Err(e) = validator.validate(args) {

            return Err(Fault::new("INVALID_ARGUMENT", "mcp.arguments", e.to_string()).into());
        }

        let request = CallToolRequestParams::new(name.to_owned())
            .with_arguments(args.as_object().context("arguments 需要是对象")?.clone());

        let started = std::time::Instant::now();

        let result = tokio::select! {
            biased;
            _=action.cancel.cancelled()=>return Err(Fault::new("OUTCOME_UNKNOWN","mcp.cancel","已请求取消，不能确认游戏操作是否已完成").into()),
            result=client.call_tool_once(request)=>result,
        };

        match result {
            Ok(CallToolResponse::Complete(output)) if r.args["measure"] == true => Ok(json!({
                "measured_request":r.id, "downstream_ms":started.elapsed().as_millis(),"result":output
            })),
            Ok(CallToolResponse::Complete(output)) => Ok(serde_json::to_value(output)?),
            Ok(_) => Err(Fault::new("MCP_UNSUPPORTED", "mcp.receive", "不支持后台任务或交互式输入").into()),
            Err(ServiceError::McpError(error)) => {
                Err(Fault::new("MCP_PROTOCOL", "mcp.receive", error.to_string()).into())
            },
            Err(_) => {

                let mut guard = slot.lock().await;

                if guard
                    .connection
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(&client, &c.client))
                {

                    guard.connection.take();

                    guard.error = Some("下游响应中断".into());

                    if self.active() {

                        let _ = guard.ready(&config, cwd).await;
                    }
                }

                Err(Fault::new(
                    "OUTCOME_UNKNOWN",
                    "mcp.receive",
                    "工具已发送，未能取得确定结果。未重放该调用。",
                )
                .into())
            },
        }
    }
}

pub async fn probe(server: &Server, cwd: &Path) -> Result<usize> {

    let mut slot = Slot::default();

    let (_, tools) = slot.ready(server, cwd).await?;

    if let Some(link) = slot.connection.take() {

        link.close().await;
    }

    Ok(tools.len())
}

impl Node {
    pub fn registered(&self, peer: &str, r: &Request) -> Result<Value> {

        let root = key(Path::new(&r.root));

        let session = self
            .sessions()
            .into_iter()
            .find(|s| s.peer == peer && s.root == root && s.active());

        let config = Config::load(&self.home)?;

        let items = config.mcp.iter().map(|cfg| {

            let mut v = if let Some(active) = &session {

                let slot = active.services.slot(&cfg.name);

                slot.try_lock()
                    .map(|s| s.state(cfg))
                    .unwrap_or_else(|_| json!({"status":"connecting"}))
            } else {

                json!({"status":"registered"})
            };

            v["name"] = json!(cfg.name);

            v["scope"] = json!(cfg.scope.as_deref().unwrap_or("project"));

            v["transport"] = json!(cfg.transport);

            v
        });

        paginate(r, items)
    }
}
