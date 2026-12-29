use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use relay_core::error::{Fault, Stage};
use relay_core::{PROTOCOL_MAJOR, Request, config, storage};
use relay_protocol::identity::{Device, Devices, Identity};
use relay_protocol::{Frame, call, discovery, transport};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

pub struct Controller {
    pub home:     PathBuf,
    pub projects: crate::session::Projects,
    local:        Arc<Identity>,
    devices:      Mutex<Devices>,
    channels:     Mutex<BTreeMap<String, Channel>>,
}

fn local_device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

impl Controller {
    pub fn new(home: PathBuf) -> Result<Self> {
        let devices = storage::read_or_default(&home.join("devices.json"))?;

        Ok(Self {
            local: Identity::load(&home)?,
            projects: crate::session::Projects::load(&home)?,
            devices: Mutex::new(devices),
            channels: Mutex::new(BTreeMap::new()),
            home,
        })
    }

    pub fn device(&self, name: &str) -> Result<(String, Device)> {
        let fallback = if name.is_empty() {
            config::default_device(&self.home)?
        } else {
            name.to_owned()
        };

        let devices = self.devices.lock().unwrap();

        let key = if fallback.is_empty() && devices.len() == 1 {
            devices.keys().next().unwrap()
        } else {
            &fallback
        };

        let value = devices.get(key).ok_or_else(|| {
            Fault::new(
                "UNAVAILABLE",
                "devices",
                "未指定有效设备，先运行 devrelay devices 或 pair",
            )
        })?;

        Ok((key.clone(), value.clone()))
    }

    fn save(&self, name: &str, device: Option<Device>) -> Result<()> {
        let mut guard = self.devices.lock().unwrap();

        let mut next = guard.clone();

        if let Some(d) = device {
            ensure!(
                next.get(name).is_none_or(|old| old.fingerprint == d.fingerprint),
                "该别名已配对其他设备"
            );

            next.insert(name.to_owned(), d);
        } else {
            next.remove(name);
        }

        storage::write(&self.home.join("devices.json"), &next)?;

        *guard = next;

        Ok(())
    }

    async fn pair(&self, r: &Request) -> Result<Value> {
        let name = r.arg("name")?;

        ensure!(!name.trim().is_empty() && name.len() <= 80, "请提供有效设备别名");

        let fp = r.arg("fingerprint")?.replace(':', "").to_uppercase();

        ensure!(
            fp.len() == 64 && fp.bytes().all(|c| c.is_ascii_hexdigit()),
            "需要完整 SHA-256 指纹"
        );

        let device = Device {
            address:     r.arg("address")?.into(),
            fingerprint: fp,
        };

        ensure!(
            self.devices
                .lock()
                .unwrap()
                .get(name)
                .is_none_or(|old| old.fingerprint == device.fingerprint),
            "该别名已配对其他设备"
        );

        let channel = transport::connect(self.local.clone(), device.clone())
            .await
            .stage("UNAVAILABLE", "pair.connect")?;

        let result = timeout(
            Duration::from_secs(8),
            call(
                channel,
                &Request::new("pair", json!({"code":r.arg("code")?,"device":local_device_name()})),
            ),
        )
        .await
        .stage("OUTCOME_UNKNOWN", "pair")??;

        ensure!(result["fingerprint"] == device.fingerprint, "设备身份不一致");

        self.save(name, Some(device))?;

        Ok(result)
    }

    async fn hello(&self, channel: Channel, device: &Device) -> Result<()> {
        let hello = Request::new("hello", json!({"major":PROTOCOL_MAJOR,"device":local_device_name()}));

        let info = timeout(Duration::from_secs(7), call(channel, &hello))
            .await
            .context("等待握手超时")??;

        ensure!(
            info["major"] == PROTOCOL_MAJOR && info["fingerprint"] == device.fingerprint,
            "设备或协议不匹配"
        );

        Ok(())
    }

    pub async fn channel(&self, name: &str, device: &Device) -> Result<Channel> {
        let known = self.channels.lock().unwrap().get(&device.fingerprint).cloned();

        if let Some(c) = known {
            if self.hello(c.clone(), device).await.is_ok() {
                return Ok(c);
            }

            self.channels.lock().unwrap().remove(&device.fingerprint);
        }

        let connect = |d: Device| async move {
            let channel = transport::connect(self.local.clone(), d.clone()).await?;

            self.hello(channel.clone(), &d).await?;

            Ok::<_, anyhow::Error>(channel)
        };

        let channel = match connect(device.clone()).await {
            Ok(c) => c,
            Err(initial) => {
                let found = discovery::browse(Duration::from_secs(2)).await.unwrap_or_default();

                let mut new_channel = None;

                for candidate in found.into_iter().filter(|d| d.fingerprint == device.fingerprint) {
                    for address in candidate.addresses {
                        if address == device.address {
                            continue;
                        }

                        let updated = Device {
                            address,
                            fingerprint: device.fingerprint.clone(),
                        };

                        if let Ok(c) = connect(updated.clone()).await {
                            self.save(name, Some(updated))?;

                            new_channel = Some(c);

                            break;
                        }
                    }
                }

                match new_channel {
                    Some(c) => c,
                    None => return Err(initial).context("无法连接已配对设备"),
                }
            },
        };

        self.channels
            .lock()
            .unwrap()
            .insert(device.fingerprint.clone(), channel.clone());

        Ok(channel)
    }

    pub async fn handle(
        self: &Arc<Self>,
        req: &Request,
        _output: mpsc::Sender<Frame>,
        _cancel: CancellationToken,
    ) -> Result<Value> {
        match req.op.as_str() {
            "update" => self.update(req, _cancel).await,
            "pair" => self.pair(req).await,
            "devices" => Ok(serde_json::to_value(&*self.devices.lock().unwrap())?),
            "discover" => Ok(serde_json::to_value(discovery::browse(Duration::from_secs(3)).await?)?),
            "unpair" => {
                let (name, d) = self.device(req.arg("name")?)?;

                let revoked = match self.channel(&name, &d).await {
                    Ok(ch) => matches!(timeout(Duration::from_secs(6), call(ch, req)).await, Ok(Ok(_))),
                    Err(_) => false,
                };

                self.save(&name, None)?;

                self.projects.release_device(&self.home, &d.fingerprint)?;

                self.channels.lock().unwrap().remove(&d.fingerprint);

                Ok(json!({"local_removed":true,"remote_revoked":revoked}))
            },
            "status" | "list_servers" => {
                let root = config::key(std::path::Path::new(&req.root));

                let active = self.projects.session(&root);

                let path = std::path::Path::new(&req.root);

                let config = if active.is_none() && path.is_absolute() && path.join("devrelay.toml").is_file() {
                    Some(config::Project::load(&self.home, path, &req.device)?)
                } else {
                    None
                };

                let target = active
                    .as_ref()
                    .map(|s| s.project.device.as_str())
                    .or_else(|| config.as_ref().map(|p| p.device.as_str()))
                    .unwrap_or(&req.device);

                ensure!(req.device.is_empty() || target == req.device, "活动项目不能更换设备");

                let (name, d) = self.device(target)?;

                let channel = self.channel(&name, &d).await.stage("UNAVAILABLE", "connect")?;

                let start = Instant::now();

                let mut request = req.clone();

                if let Some(p) = config {
                    request.args["workdir"] = json!(p.test.remote_workdir);
                }

                if req.op == "status" {
                    self.hello(channel.clone(), &d).await.stage("UNAVAILABLE", "ping")?;
                }

                let ping = start.elapsed().as_secs_f64() * 1000.0;

                let mut value = timeout(Duration::from_secs(12), call(channel, &request))
                    .await
                    .stage("UNAVAILABLE", "status")??;

                if req.op == "list_servers" {
                    return Ok(value);
                }

                value["elapsed_ms"] = json!(start.elapsed().as_millis());

                value["latency_ms"] = json!(ping);

                value["address"] = json!(d.address);

                value["alias"] = json!(name);

                value["sync_error"] = json!(self.projects.last_error(&root));

                if !value["sync_error"].is_null() && value["project"]["state"] == "ready" {
                    value["project"]["state"] = json!("blocked");

                    if let Some(projects) = value["projects"].as_array_mut() {
                        for project in projects {
                            if project["root"]
                                .as_str()
                                .is_some_and(|path| config::key(std::path::Path::new(path)) == root)
                            {
                                project["state"] = json!("blocked");
                            }
                        }
                    }
                }

                Ok(value)
            },
            "stats" => self
                .projects
                .stats
                .report(&config::key(std::path::Path::new(&req.root))),
            "start" => {
                let value = self.project_op(req, _output, _cancel).await?;

                self.watch_sessions();

                Ok(value)
            },
            "call_tool_wait" => {
                let request = Request {
                    op: "call_tool".into(),
                    ..req.clone()
                };

                crate::wait::call(self, &request, _output, _cancel).await
            },
            "call_tool" => crate::wait::call(self, req, _output, _cancel).await,
            "upload_file" | "download_file" | "verify" | "stop" | "stop_if" | "sync" | "run" | "list_tools"
            | "describe_tool" | "read_file" | "read_image" | "tail_file" | "read_changes" | "wait_for_content"
            | "batch_read" | "list_directory" | "search_files" | "search_content" | "file_info" | "list_windows"
            | "get_window_info" | "capture_window" | "capture_screen" | "start_recording" | "recording_status"
            | "stop_recording" => self.project_op(req, _output, _cancel).await,
            _ => Err(Fault::new("INVALID_ARGUMENT", "controller", "不支持的请求").into()),
        }
    }
}
