use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, VERSION, storage};
use relay_protocol::identity::{Device, Identity};
use relay_protocol::update::{Manifest, NAME, capabilities, file_hash};
use relay_protocol::{CHUNK, Frame, Output, call, finish, transport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use tonic::Streaming;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::service::Node;

#[cfg(test)]
#[path = "tests/update.rs"]
mod tests;

pub const PRODUCT: &str = concat!("DevRelayNode/win-x64/v1/", env!("CARGO_PKG_VERSION"), "/");

const PREFIX: &str = ".devrelay-update-";

enum Cleanup {
    Done,
    Busy(String),
}

#[derive(Default)]

pub struct Maintenance {
    pub mode:      OnceLock<Mode>,
    pub switching: Mutex<bool>,
    hash:          OnceLock<String>,
}

#[derive(Clone, Serialize, Deserialize)]

pub struct Mode {
    pub address:      SocketAddr,
    pub console:      bool,
    pub no_discovery: bool,
}

#[derive(Serialize, Deserialize)]

struct Plan {
    id:       String,
    node:     String,
    from:     String,
    old_hash: String,
    target:   Manifest,
    mode:     Mode,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn folder(id: &str) -> Result<String> {
    ensure!(valid_id(id), "更新标识不合法");
    Ok(format!("{PREFIX}{id}"))
}

fn folder_id(name: &OsStr) -> Option<&str> {
    let id = name.to_str()?.strip_prefix(PREFIX)?;
    valid_id(id).then_some(id)
}

fn install_dir() -> Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(NAME)) {
        return Ok(None);
    }
    Ok(exe.parent().map(Path::to_path_buf))
}

fn remove_folder(dir: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        ensure!(
            !kind.is_symlink() && kind.is_file(),
            "更新临时目录包含非文件项 {}",
            entry.path().display()
        );
        match fs::remove_file(entry.path()) {
            Ok(()) => {},
            Err(e) if e.kind() == ErrorKind::NotFound => {},
            Err(e) => return Err(e.into()),
        }
    }
    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn cleanup_dir(install_dir: &Path, home: &Path, switching: &Mutex<bool>) -> Result<Cleanup> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(install_dir)? {
        let entry = entry?;
        if let Some(id) = folder_id(&entry.file_name()) {
            dirs.push((id.to_owned(), entry.path()));
        }
    }
    if dirs.is_empty() || *switching.lock().unwrap() {
        return Ok(Cleanup::Done);
    }
    let _gate = match storage::lock(&home.join("update.lock")) {
        Ok(gate) => gate,
        Err(e) => return Ok(Cleanup::Busy(e.to_string())),
    };
    if *switching.lock().unwrap() {
        return Ok(Cleanup::Done);
    }
    let active = pending(home)?;
    let last_state = last(home)?;
    let rollback_failed = (last_state["state"] == "rollback_failed")
        .then(|| last_state["id"].as_str())
        .flatten();
    let mut busy = None;
    for (id, dir) in dirs {
        if active.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&id))
            || rollback_failed.is_some_and(|p| p.eq_ignore_ascii_case(&id))
        {
            continue;
        }
        if let Err(e) = remove_folder(&dir) {
            busy = Some(format!("{}: {e:#}", dir.display()));
        }
    }
    Ok(match busy {
        Some(reason) => Cleanup::Busy(reason),
        None => Cleanup::Done,
    })
}

fn write_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut f = File::create_new(path)?;

    f.write_all(contents)?;

    f.sync_all()?;

    Ok(())
}

fn detached(path: &Path) -> Command {
    let mut command = Command::new(path);

    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    command
}

pub fn last(home: &Path) -> Result<Value> {
    storage::read_or_default(&home.join("update.json"))
}

pub fn pending(home: &Path) -> Result<Option<String>> {
    storage::read_or_default(&home.join("update.pending"))
}

impl Plan {
    fn report(&self, home: &Path, state: &str, message: &str) -> Result<Value> {
        let result = json!({"id":self.id,"from":self.from,"to":self.target.version,"sha256":self.target.sha256,
            "state":state,"message":message,"updated_at":relay_core::now()});

        storage::write(&home.join("update.json"), &result)?;

        let _ = storage::audit(home, &format!("{} update {state}", self.id));

        Ok(result)
    }

    fn finish(&self, home: &Path, state: &str, message: &str) -> Result<()> {
        self.report(home, state, message)?;

        fs::remove_file(home.join("update.pending"))?;

        Ok(())
    }

    fn launch(&self, exe: &Path) -> Result<Child> {
        let mut command = detached(exe);

        command
            .arg("--activation")
            .arg(&self.id)
            .arg("--bind")
            .arg(self.mode.address.to_string());

        if self.mode.console {
            command.arg("--console");
        }

        if self.mode.no_discovery {
            command.arg("--no-discovery");
        }

        Ok(command.spawn()?)
    }

    async fn check(&self, home: &Path, expected: &str) -> Result<()> {
        let identity = Identity::load(home)?;

        ensure!(identity.id() == self.node, "本机身份发生变化");

        let mut address = self.mode.address;

        if address.ip().is_unspecified() {
            address.set_ip(
                if address.is_ipv4() {
                    std::net::Ipv4Addr::LOCALHOST.into()
                } else {
                    std::net::Ipv6Addr::LOCALHOST.into()
                },
            );
        }

        let device = Device {
            address:     address.to_string(),
            fingerprint: self.node.clone(),
        };

        let channel = transport::connect(identity, device).await?;

        let value = call(channel, &Request::new("health", json!({}))).await?;

        ensure!(
            value["version"] == expected && value["fingerprint"] == self.node && value["pending"] == self.id,
            "版本、设备身份或更新标识不符"
        );

        Ok(())
    }

    async fn boot(&self, home: &Path, exe: &Path, expected: &str) -> Result<()> {
        let mut child = self.launch(exe)?;

        let until = Instant::now() + Duration::from_secs(15);

        let mut failed = String::new();

        while Instant::now() < until {
            sleep(Duration::from_millis(300)).await;

            ensure!(child.try_wait()?.is_none(), "候选版本启动后立即退出");

            match timeout(Duration::from_secs(2), self.check(home, expected)).await {
                Ok(Ok(())) => {
                    sleep(Duration::from_millis(600)).await;

                    ensure!(child.try_wait()?.is_none(), "新进程在健康检查期间退出");

                    return Ok(());
                },
                Ok(Err(e)) => failed = e.to_string(),
                Err(_) => failed = "健康检查超时".into(),
            }
        }

        if child.try_wait()?.is_none() {
            child.kill()?;

            child.wait()?;
        }

        anyhow::bail!("新进程未通过本机检查，{failed}")
    }
}

impl Node {
    pub fn version(&self) -> Result<Value> {
        let mut info = capabilities();

        info["version"] = json!(VERSION);

        info["fingerprint"] = json!(self.id);

        info["product"] = json!(PRODUCT);

        info["pending"] = json!(pending(&self.home)?);

        Ok(info)
    }

    async fn sweep_updates(&self, attempts: usize, interval: Duration) {
        let dir = match install_dir() {
            Ok(Some(dir)) => dir,
            Ok(None) => return,
            Err(e) => {
                self.log(&format!("update cleanup: {e:#}"));
                return;
            },
        };
        let mut last_busy = None;
        for _ in 0..attempts {
            match cleanup_dir(&dir, &self.home, &self.maintenance.switching) {
                Ok(Cleanup::Done) => return,
                Ok(Cleanup::Busy(reason)) => last_busy = Some(reason),
                Err(e) => {
                    self.log(&format!("update cleanup: {e:#}"));
                    return;
                },
            }
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                _ = sleep(interval) => {},
            }
        }
        if let Some(reason) = last_busy {
            self.log(&format!("update cleanup: {reason}"));
        }
    }

    pub async fn reap_updates(self: Arc<Self>) {
        self.sweep_updates(100, Duration::from_millis(200)).await;
    }

    pub async fn update_status(&self) -> Result<Value> {
        let current_pending = pending(&self.home)?;
        let last_state = last(&self.home)?;
        let finishing = matches!(
            last_state["state"].as_str(),
            Some("succeeded" | "rolled_back" | "failed")
        ) && current_pending.as_deref() == last_state["id"].as_str();
        if current_pending.is_none() || finishing {
            self.sweep_updates(20, Duration::from_millis(100)).await;
        }

        let mut info = self.version()?;

        let digest = match self.maintenance.hash.get() {
            Some(hash) => hash.clone(),
            None => {
                let digest = file_hash(&std::env::current_exe()?)?;

                let _ = self.maintenance.hash.set(digest.clone());

                digest
            },
        };

        info["sha256"] = json!(digest);

        info["last_update"] = last(&self.home)?;

        Ok(info)
    }

    pub async fn update(&self, peer: &str, req: &Request, input: &mut Streaming<Frame>, tx: &Output) -> Result<Value> {
        {
            let mut gate = self.maintenance.switching.lock().unwrap();

            ensure!(
                !*gate && pending(&self.home)?.is_none() && !self.sessions().iter().any(|s| s.active()),
                Fault::new("BUSY", "update", "存在活动项目或正在更新，请先结束测试")
            );

            *gate = true;
        }

        let result = self
            .stage_update(peer, req, input, tx)
            .await
            .stage("UPDATE_FAILED", "update.stage");

        if result.is_err() {
            *self.maintenance.switching.lock().unwrap() = false;
        } else {
            let shutdown = self.shutdown.clone();

            tokio::spawn(async move {
                sleep(Duration::from_millis(650)).await;

                shutdown.cancel();
            });
        }

        result
    }

    async fn stage_update(
        &self,
        peer: &str,
        req: &Request,
        input: &mut Streaming<Frame>,
        tx: &Output,
    ) -> Result<Value> {
        let manifest: Manifest = serde_json::from_value(req.args.clone())?;

        manifest.validate()?;

        let exe = std::env::current_exe()?;

        ensure!(
            exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(NAME)),
            "请使用标准执行端文件名"
        );

        let dir = exe.parent().context("缺少安装目录")?.join(folder(&req.id)?);

        let mode = self.maintenance.mode.get().context("没有监听参数")?.clone();

        finish(tx, &json!({"state":"receiving"})).await?;

        let mut bytes = Vec::with_capacity(manifest.bytes);

        loop {
            let frame = timeout(Duration::from_secs(30), input.message())
                .await??
                .context("更新流中断")?;

            if frame.kind == "commit" {
                break;
            }

            ensure!(
                frame.kind == "chunk"
                    && !frame.data.is_empty()
                    && frame.data.len() <= CHUNK
                    && bytes.len() + frame.data.len() <= manifest.bytes,
                "更新块不合法"
            );

            bytes.extend_from_slice(&frame.data);
        }

        ensure!(self.access.lock().unwrap().known(peer), "授权已被撤销");

        let node = self.id.clone();

        let id = req.id.clone();

        let home = self.home.clone();

        tokio::task::spawn_blocking(move || {
            manifest.verify(&bytes)?;

            fs::create_dir(&dir).context("无法写入安装目录")?;

            let previous = dir.join("previous.exe");

            let candidate = dir.join("candidate.exe");

            let result = (|| {
                write_file(&candidate, &bytes)?;

                let old_hash = file_hash(&exe)?;

                fs::copy(&exe, &previous)?;

                ensure!(file_hash(&previous)? == old_hash, "备份摘要不一致");

                let plan = Plan {
                    id,
                    node,
                    mode,
                    from: VERSION.into(),
                    old_hash,
                    target: manifest,
                };

                storage::write(&dir.join("plan.json"), &plan)?;

                let response = plan.report(&home, "staged", "已校验更新，等待切换")?;

                storage::write(&home.join("update.pending"), &plan.id)?;

                if let Err(e) = detached(&previous).arg("--apply-update").arg(&plan.id).spawn() {
                    plan.finish(&home, "failed", &e.to_string())?;

                    return Err(e.into());
                }

                Ok(response)
            })();

            if result.is_err() {
                let _ = remove_folder(&dir);
            }

            result
        })
        .await?
    }
}

async fn replace(from: &Path, to: &Path) -> Result<()> {
    for i in 0..20 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if i == 19 => return Err(e).context("无法切换程序，请检查文件锁和写入权限"),
            Err(_) => sleep(Duration::from_millis(150)).await,
        }
    }

    unreachable!()
}

pub fn recover(home: &Path, id: &str) -> Result<()> {
    let exe = std::env::current_exe()?;

    let dir = exe.parent().context("缺少安装目录")?.join(folder(id)?);

    let previous = dir.join("previous.exe");

    let plan: Plan = storage::read(&dir.join("plan.json"))?;

    ensure!(
        plan.id == id && file_hash(&previous)? == plan.old_hash,
        "请手动恢复已验证的旧版本"
    );

    detached(&previous)
        .arg("--apply-update")
        .arg(id)
        .arg("--recover")
        .spawn()?;

    storage::audit(home, &format!("{id} recovery requested"))
}

pub async fn apply(home: &Path, id: &str, recovery: bool) -> Result<()> {
    let previous = std::env::current_exe()?;

    let dir = previous.parent().context("缺少版本目录")?;

    let name = folder(id)?;

    ensure!(
        dir.file_name() == Some(std::ffi::OsStr::new(&name))
            && previous.file_name().is_some_and(|n| n == "previous.exe"),
        "更新程序路径不匹配"
    );

    let exe = dir.parent().context("缺少安装目录")?.join(NAME);

    let _gate = storage::lock(&home.join("update.lock"))?;

    ensure!(pending(home)?.as_deref() == Some(id), "更新请求已过期");

    let plan: Plan = storage::read(&dir.join("plan.json"))?;

    ensure!(
        plan.id == id && file_hash(&previous)? == plan.old_hash,
        "备份版本校验失败"
    );

    let deadline = Instant::now() + Duration::from_secs(15);

    loop {
        if storage::lock(&home.join("instance.lock")).is_ok() {
            break;
        }

        if Instant::now() > deadline {
            plan.finish(home, "failed", "旧进程仍在运行，未切换版本")?;

            return Ok(());
        }

        sleep(Duration::from_millis(150)).await;
    }

    let candidate = dir.join("candidate.exe");

    let activation = async {
        ensure!(!recovery, "恢复上次中断的版本切换");

        ensure!(file_hash(&exe)? == plan.old_hash, "已安装程序已改变");

        ensure!(
            file_hash(&candidate)?.eq_ignore_ascii_case(&plan.target.sha256),
            "候选程序摘要不符"
        );

        plan.report(home, "checking", "正在切换版本并检查服务")?;

        replace(&candidate, &exe).await?;

        plan.boot(home, &exe, &plan.target.version).await
    }
    .await;

    match activation {
        Ok(()) => plan.finish(home, "succeeded", "执行端已重启并通过本机双向 TLS 健康检查"),
        Err(e) => {
            let reason = format!("{e:#}");

            plan.report(home, "recovering", &reason)?;

            let restore = async {
                if !file_hash(&exe).is_ok_and(|hash| hash == plan.old_hash) {
                    let temp = dir.join("restore.exe");

                    let _ = fs::remove_file(&temp);

                    fs::copy(&previous, &temp)?;

                    ensure!(file_hash(&temp)? == plan.old_hash, "回滚文件不一致");

                    replace(&temp, &exe).await?;
                }

                plan.boot(home, &exe, &plan.from).await
            }
            .await;

            match restore {
                Ok(()) => plan.finish(home, "rolled_back", &reason),
                Err(e) => {
                    plan.report(
                        home,
                        "rollback_failed",
                        &format!("{reason}。恢复失败 {e:#}，请从 previous.exe 手动恢复"),
                    )?;

                    Err(e)
                },
            }
        },
    }
}
