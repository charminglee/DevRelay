use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Seek, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use relay_core::config::{Project, resolve, under};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, new_id};
use relay_protocol::{CHUNK, Exchange, Frame, Output};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tonic::Streaming;
use tonic::transport::Channel;
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};

use crate::fs::{checked_name, file_hash, pin, plain_file};

#[cfg(test)]
#[path = "tests/transfer.rs"]
mod tests;

const IDLE: Duration = Duration::from_secs(120);

struct Transfer {
    local:     PathBuf,
    remote:    PathBuf,
    upload:    bool,
    overwrite: bool,
}

impl Transfer {
    fn parse(project: &Project, home: &Path, request: &Request, node: bool) -> Result<Self> {
        let upload = request.op == "upload_file";
        let (from, to) = if upload {
            ("local_path", "remote_path")
        } else {
            ("remote_path", "local_path")
        };
        let source = Path::new(request.arg(from)?);
        let target = match request.args.get(to) {
            Some(value) => PathBuf::from(value.as_str().context("目标路径必须为字符串")?),
            None => Path::new(".tmp").join(source.file_name().context("缺少源文件名")?),
        };
        let (local, remote) = if upload {
            (source, target.as_path())
        } else {
            (target.as_path(), source)
        };
        let local = project_path(&project.root, local)?;
        let remote = project_path(&project.test.remote_workdir, remote)?;
        let path = if node { &remote } else { &local };
        ensure!(under(path, home).is_none(), "禁止访问 DevRelay 状态目录");
        for mapping in project.mapping.iter().filter(|m| m.sync) {
            let (dest, root) = if upload {
                (&remote, &mapping.remote)
            } else {
                (&local, &mapping.local)
            };
            ensure!(
                under(dest, root).is_none() && under(root, dest).is_none(),
                "目标与同步映射 {} 重叠，请改用映射外的 .tmp 目录",
                mapping.name
            );
        }
        let overwrite = match request.args.get("overwrite") {
            None => false,
            Some(value) => value.as_bool().context("overwrite 必须是布尔值")?,
        };
        Ok(Self {
            local,
            remote,
            upload,
            overwrite,
        })
    }
}

fn project_path(root: &Path, input: &Path) -> Result<PathBuf> {
    let raw = input.to_str().context("文件名不是有效 Unicode")?;
    ensure!(
        !raw.ends_with(['\\', '/']) && !raw.contains(['\0', '*', '?', '<', '>', '|', '"']),
        "需要单个文件路径"
    );
    let path = resolve(input, Some(root))?;
    let relative = under(&path, root).context("文件路径超出项目根目录")?;
    checked_name(&relative)?;
    for part in relative.iter() {
        let name = part.to_string_lossy();
        let stem = name.split('.').next().unwrap().trim_end().to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")),
                Some("¹" | "²" | "³")
            ),
            "不允许设备路径"
        );
        ensure!(
            !name.eq_ignore_ascii_case(".git")
                && !name
                    .as_bytes()
                    .windows(2)
                    .any(|p| p[0] == b'~' && p[1].is_ascii_digit()),
            "禁止访问 .git 或使用短路径别名"
        );
    }
    Ok(root.join(relative))
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Info {
    bytes:  u64,
    blake3: String,
}

impl Info {
    fn receipt(&self, skipped: bool) -> Value {
        json!({"bytes":self.bytes,"blake3":self.blake3,"skipped":skipped})
    }

    fn read(file: &File) -> Result<Self> {
        Ok(Self {
            bytes:  file.metadata()?.len(),
            blake3: file_hash(file.try_clone()?)?,
        })
    }

    fn existing(path: &Path) -> Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(_) => Ok(Some(Self::read(&plain_file(path)?)?)),
        }
    }
}

struct Pending {
    file:     Option<File>,
    temp:     PathBuf,
    dest:     PathBuf,
    previous: Option<Info>,
    _dirs:    Vec<File>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.file.take();
        if !self.temp.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

impl Pending {
    fn prepare(dest: PathBuf, info: &Info, overwrite: bool) -> Result<Option<Self>> {
        let dirs = pin(dest.parent().context("目标缺少父目录")?, true)?;
        let previous = Info::existing(&dest)?;
        if previous.as_ref() == Some(info) {
            return Ok(None);
        }
        ensure!(
            overwrite || previous.is_none(),
            Fault::new(
                "ALREADY_EXISTS",
                "transfer.prepare",
                "目标内容不同，确认替换后再指定 overwrite"
            )
        );
        let temp = dest.with_file_name(format!(".devrelay-{}.part", new_id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&temp)?;
        Ok(Some(Self {
            file: Some(file),
            temp,
            dest,
            previous,
            _dirs: dirs,
        }))
    }

    fn commit(mut self, info: &Info, cancel: &CancellationToken) -> Result<()> {
        let file = self.file.as_mut().unwrap();
        file.sync_all()?;
        file.rewind()?;
        ensure!(
            Info::read(file)? == *info,
            Fault::new("VERIFY_FAILED", "transfer.verify", "长度或 BLAKE3 校验失败")
        );
        ensure!(
            Info::existing(&self.dest)? == self.previous,
            Fault::new("TARGET_CHANGED", "transfer.commit", "传输期间目标已改变")
        );
        let from: Vec<_> = self.temp.as_os_str().encode_wide().chain([0]).collect();
        let to: Vec<_> = self.dest.as_os_str().encode_wide().chain([0]).collect();
        let flags = if self.previous.is_some() {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
        ensure!(!cancel.is_cancelled(), cancelled());
        self.file.take();
        // 同目录移动。首次写入时由系统保证不替换并发创建的文件。
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        self.temp.clear();
        Ok(())
    }
}

enum Sender<'a> {
    Client(&'a mpsc::Sender<Frame>),
    Node(&'a Output),
}

struct Pipe<'a> {
    tx:     Sender<'a>,
    rx:     &'a mut Streaming<Frame>,
    cancel: &'a CancellationToken,
}

fn cancelled() -> Fault {
    Fault::new("CANCELLED", "transfer", "单文件传输已取消")
}

async fn wait<T>(cancel: &CancellationToken, op: impl Future<Output=Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled().into()),
        result = timeout(IDLE, op) => result.map_err(|_|Fault::new("TIMEOUT","transfer","等待文件传输超时"))?,
    }
}

impl Pipe<'_> {
    async fn send(&self, frame: Frame) -> Result<()> {
        wait(self.cancel, async {
            match self.tx {
                Sender::Client(tx) => tx.send(frame).await?,
                Sender::Node(tx) => tx.send(Ok(frame)).await?,
            }
            Ok(())
        })
        .await
    }

    async fn next(&mut self, kind: &str) -> Result<Frame> {
        let frame = wait(self.cancel, async {
            self.rx.message().await?.context("文件传输连接提前关闭")
        })
        .await?;
        if frame.kind == "error" {
            return Err(frame.decode_json::<Fault>()?.into());
        }
        ensure!(frame.kind == kind, "预期文件帧 {kind}，收到 {}", frame.kind);
        Ok(frame)
    }

    async fn send_file(&mut self, path: PathBuf) -> Result<(Info, bool)> {
        let (mut file, info, _dirs) = wait(self.cancel, async {
            spawn_blocking(move || {
                let dirs = pin(path.parent().context("缺少源文件父目录")?, false)?;
                let mut file = plain_file(&path)?;
                let info = Info::read(&file)?;
                file.rewind()?;
                Ok((tokio::fs::File::from_std(file), info, dirs))
            })
            .await?
        })
        .await?;
        self.send(Frame::json("file", &info)?).await?;
        let skipped: bool = self.next("skip").await?.decode_json()?;
        if !skipped {
            let mut remaining = info.bytes;
            while remaining > 0 {
                let mut chunk = vec![0; remaining.min(CHUNK as u64) as usize];
                wait(self.cancel, async { Ok(file.read_exact(&mut chunk).await?) }).await?;
                remaining -= chunk.len() as u64;
                self.send(Frame::bytes("chunk", chunk)).await?;
            }
        }
        Ok((info, skipped))
    }

    async fn receive_file(&mut self, path: PathBuf, overwrite: bool) -> Result<(Info, bool)> {
        let info: Info = self.next("file").await?.decode_json()?;
        ensure!(blake3::Hash::from_hex(&info.blake3).is_ok(), "文件摘要无效");
        let (info, pending) = wait(self.cancel, async {
            spawn_blocking(move || {
                let pending = Pending::prepare(path, &info, overwrite)?;
                Ok((info, pending))
            })
            .await?
        })
        .await?;
        let skipped = pending.is_none();
        self.send(Frame::json("skip", &skipped)?).await?;
        let received = if let Some(mut staging) = pending {
            let mut remaining = info.bytes;
            while remaining > 0 {
                let frame = self.next("chunk").await?;
                ensure!(
                    !frame.data.is_empty() && frame.data.len() <= CHUNK && frame.data.len() as u64 <= remaining,
                    "文件块长度无效"
                );
                remaining -= frame.data.len() as u64;
                staging = wait(self.cancel, async move {
                    spawn_blocking(move || {
                        staging.file.as_mut().unwrap().write_all(&frame.data)?;
                        Ok(staging)
                    })
                    .await?
                })
                .await?;
            }
            Some(staging)
        } else {
            None
        };
        // 下载在收到节点成功终帧后才替换本地文件。上传等待控制端明确提交。
        match self.tx {
            Sender::Client(_) => {
                let ack: Value = self.next("result").await?.decode_json()?;
                ensure!(ack == info.receipt(skipped), "下载确认与源文件信息不一致");
            },
            Sender::Node(_) => {
                self.next("commit").await?;
            },
        }
        if let Some(pending) = received {
            let cancel = self.cancel.clone();
            return spawn_blocking(move || {
                pending.commit(&info, &cancel)?;
                Ok((info, false))
            })
            .await?;
        }
        Ok((info, true))
    }
}

pub async fn client(
    channel: Channel,
    project: &Project,
    home: &Path,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<Value> {
    let start = Instant::now();
    let t = Transfer::parse(project, home, request, false).stage("INVALID_ARGUMENT", "transfer.path")?;
    let mut link = wait(cancel, Exchange::open(channel, request))
        .await
        .stage("UNAVAILABLE", "transfer.open")?;
    let mut pipe = Pipe {
        tx: Sender::Client(&link.send),
        rx: &mut link.recv,
        cancel,
    };
    let (info, skipped) = if t.upload {
        let (info, skipped) = pipe.send_file(t.local.clone()).await?;
        pipe.send(Frame::bytes("commit", Vec::new())).await?;
        // 提交后的断线无法推断远端是否已替换文件，等待确认且不自动重放。
        let ack = timeout(IDLE, link.result())
            .await
            .stage("OUTCOME_UNKNOWN", "transfer.confirm")?
            .stage("OUTCOME_UNKNOWN", "transfer.confirm")?;
        ensure!(
            ack == info.receipt(skipped),
            Fault::new("OUTCOME_UNKNOWN", "transfer.confirm", "上传确认与源文件信息不一致")
        );
        (info, skipped)
    } else {
        pipe.receive_file(t.local.clone(), t.overwrite).await?
    };
    Ok(
        json!({"success":true,"local_path":t.local,"remote_path":t.remote,"bytes":info.bytes,"blake3":info.blake3,
        "skipped":skipped,"verified":true,"duration_ms":start.elapsed().as_millis()}),
    )
}

pub async fn node(
    input: &mut Streaming<Frame>,
    tx: &Output,
    project: &Project,
    home: &Path,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<Value> {
    let t = Transfer::parse(project, home, request, true).stage("INVALID_ARGUMENT", "transfer.path")?;
    let mut pipe = Pipe {
        tx: Sender::Node(tx),
        rx: input,
        cancel,
    };
    let (info, skipped) = if t.upload {
        pipe.receive_file(t.remote, t.overwrite).await?
    } else {
        pipe.send_file(t.remote).await?
    };
    Ok(info.receipt(skipped))
}
