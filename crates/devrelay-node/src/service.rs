use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, ensure};
use relay_core::error::Fault;
use relay_core::{PROTOCOL_MAJOR, Request, VERSION, storage};
use relay_protocol::identity::fingerprint;
use relay_protocol::rpc::relay_server::Relay;
use relay_protocol::{Frame, Output, finish};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Response, Status, Streaming};

use crate::access::Access;
use crate::capture::Capture;
use crate::journal::Journal;
use crate::session::Sessions;

pub struct Node {
    pub capture:     Capture,
    pub maintenance: crate::update::Maintenance,
    pub shutdown:    tokio_util::sync::CancellationToken,
    pub home:        PathBuf,
    pub id:          String,
    pub access:      Mutex<Access>,
    pub sessions:    Sessions,
    pub journal:     Journal,
}

impl Node {
    pub fn new(home: PathBuf, id: String) -> Result<Self> {
        Ok(Self {
            capture: Capture::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            maintenance: crate::update::Maintenance::default(),
            access: Mutex::new(Access::load(&home)?),
            sessions: Mutex::default(),
            journal: Journal::open(&home)?,
            home,
            id,
        })
    }

    pub fn log(&self, line: &str) {
        let _ = storage::audit(&self.home, line);
    }

    pub async fn revoke(&self, peer: &str) -> Result<()> {
        self.access.lock().unwrap().revoke(&self.home, peer)?;

        let mut errors = Vec::new();

        for s in self.sessions().into_iter().filter(|s| s.peer == peer && s.active()) {
            if let Err(e) = s.end(self, "unpair").await {
                errors.push(e.to_string());
            }
        }

        ensure!(errors.is_empty(), "设备已撤销，部分项目清理失败 {}", errors.join(", "));

        Ok(())
    }

    async fn handle(
        &self,
        peer: &str,
        request: &Request,
        _input: &mut Streaming<Frame>,
        _tx: &Output,
    ) -> Result<Value> {
        let denied = || Fault::new("UNAUTHORIZED", "auth", "该控制端未获授权");

        if request.op == "health" && peer == self.id {
            return self.version();
        }

        if request.op == "pair" {
            self.access.lock().unwrap().pair(
                &self.home,
                peer,
                request.arg("code")?,
                request.args["device"].as_str(),
            )?;

            return Ok(json!({"fingerprint":self.id,"version":VERSION}));
        }

        ensure!(self.access.lock().unwrap().known(peer), denied());

        match request.op.as_str() {
            "hello" => {
                ensure!(
                    request.args["major"] == PROTOCOL_MAJOR,
                    Fault::new("INCOMPATIBLE", "hello", "协议主版本不兼容")
                );

                let _ = self
                    .access
                    .lock()
                    .unwrap()
                    .note_device(&self.home, peer, request.args["device"].as_str());

                self.version()
            },
            "status" => {
                let root = relay_core::config::key(std::path::Path::new(&request.root));

                let sessions = self.sessions();

                let project = sessions.iter().find(|s| s.peer == peer && s.root == root && s.active());

                let path = project
                    .map(|s| s.project.test.remote_workdir.clone())
                    .or_else(|| {
                        request.args["workdir"]
                            .as_str()
                            .map(std::path::PathBuf::from)
                            .filter(|p| p.is_absolute())
                    })
                    .unwrap_or_else(|| self.home.clone());

                let resources = tokio::task::spawn_blocking(move || relay_windows::metrics::sample(&path)).await?;

                let active = sessions.iter().filter(|s| s.active()).count();

                let last = if root.is_empty() {
                    None
                } else {
                    self.journal
                        .last(peer, &root)?
                        .map(|(epoch, state)| json!({"epoch":epoch,"state":state}))
                };

                Ok(
                    json!({"device":std::env::var("COMPUTERNAME")?,"fingerprint":self.id,"version":VERSION,"online":true,
                    "sampled_at":relay_core::now(),"resources":resources,"active_projects":active,"last":last,"last_update":crate::update::last(&self.home)?,
                    "project":project.map(|s|s.status()),"projects":sessions.iter().filter(|s|s.peer==peer&&s.active()).map(|s|s.status()).collect::<Vec<_>>()}),
                )
            },
            "unpair" => {
                self.revoke(peer).await?;

                Ok(json!({"revoked":true}))
            },
            "list_servers" => self.registered(peer, request),
            "update_status" => self.update_status().await,
            "update" => self.update(peer, request, _input, _tx).await,
            "begin" => {
                let gate = self.maintenance.switching.lock().unwrap();

                ensure!(
                    !*gate && crate::update::pending(&self.home)?.is_none(),
                    Fault::new("BUSY", "begin", "正在更新，无法开始测试")
                );

                self.begin(peer, request)
            },
            "inspect" => self.journal.inspect(peer, request.arg("target")?),
            "last" => Ok(json!({"last":self.journal.last(peer,&request.root)?})),
            "verify_path" => {
                let mut preview = request.clone();

                preview.op = "preview".into();

                preview.args = request.args["project"].clone();

                let project = serde_json::from_value(preview.args.clone())?;

                let options = request.args["options"].clone();

                let mut result = self.sync(peer, &preview, _input, _tx).await?;

                result["path_check"] =
                    tokio::task::spawn_blocking(move || crate::verify::check_path(&project, &options)).await??;

                Ok(result)
            },
            "upload_file" | "download_file" => {
                let session = self.lookup(peer, request)?;
                let action = session.enter(request, true, true)?;
                relay_sync::transfer::node(_input, _tx, &session.project, &self.home, request, &action.cancel).await
            },
            "preview" | "sync" => self.sync(peer, request, _input, _tx).await,
            _ => self.session_op(peer, request, _tx).await,
        }
    }

    async fn serve(&self, peer: &str, mut input: Streaming<Frame>, tx: &Output, id: &mut String) -> Result<()> {
        let first = tokio::time::timeout(Duration::from_secs(10), input.message())
            .await??
            .ok_or_else(|| Status::invalid_argument("缺少请求"))?;

        ensure!(first.kind == "request", "无效请求");

        let req: Request = first.decode_json()?;

        ensure!(
            req.id.len() == 32 && req.id.bytes().all(|c| c.is_ascii_hexdigit()),
            "请求标识无效"
        );

        *id = req.id.clone();

        let mutating = matches!(
            req.op.as_str(),
            "begin"
                | "ready"
                | "run"
                | "call_tool"
                | "stop"
                | "stop_if"
                | "sync"
                | "update"
                | "upload_file"
                | "start_recording"
                | "stop_recording"
        );

        if mutating {
            ensure!(
                self.access.lock().unwrap().known(peer),
                Fault::new("UNAUTHORIZED", "auth", "未授权")
            );

            self.journal.claim(peer, &req)?;
        }

        let result = self.handle(peer, &req, &mut input, tx).await;

        if mutating {
            self.journal.complete(peer, &req, &result)?;
        }

        let result = result?;

        if !matches!(req.op.as_str(), "hello" | "heartbeat" | "status") {
            self.log(&format!("{} {} peer={} completed", req.id, req.op, &peer[..12]));
        }

        finish(tx, &result).await
    }
}

pub struct Endpoint(pub Arc<Node>);

#[tonic::async_trait]

impl Relay for Endpoint {
    type ExchangeStream = ReceiverStream<Result<Frame, Status>>;

    async fn exchange(
        &self,
        request: tonic::Request<Streaming<Frame>>,
    ) -> Result<Response<Self::ExchangeStream>, Status> {
        let certs = request
            .peer_certs()
            .ok_or_else(|| Status::unauthenticated("缺少证书"))?;

        let peer = fingerprint(certs.first().ok_or_else(|| Status::unauthenticated("无效证书"))?);

        let (tx, rx) = mpsc::channel(8);

        let node = self.0.clone();

        tokio::spawn(async move {
            let mut id = String::new();

            if let Err(e) = node.serve(&peer, request.into_inner(), &tx, &mut id).await {
                let fault = Fault::wrap(&e, "NODE_ERROR", "node", &id);

                node.log(&format!("{} {} {}", id, fault.stage, fault.code));

                let _ = tx.send(Ok(Frame::error(&fault))).await;
            }
        });

        Ok(Response::new(ReceiverStream::new(rx)))
    }
}
