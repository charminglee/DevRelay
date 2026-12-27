use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use relay_core::error::{Fault, Stage};
use relay_core::{Request, storage};
use relay_protocol::identity::fingerprint;
use relay_protocol::{CHUNK, Frame, MAX_RESULT, Parts};
use relay_windows::security::{current_sid, with_user_acl};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::controller::Controller;

fn name(home: &Path, sid: &str) -> String {

    let hash = fingerprint(home.as_os_str().as_encoded_bytes());

    format!(r"\\.\pipe\devrelay-v1-{sid}-{}", &hash[..16])
}

async fn connect(home: &Path) -> Result<NamedPipeClient> {

    let pipe = name(home, &current_sid()?);

    let start = Instant::now();

    let mut launched = false;

    loop {

        match ClientOptions::new().open(&pipe) {
            Ok(client) => return Ok(client),
            Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) && start.elapsed() < Duration::from_secs(8) => {

                if !launched && e.raw_os_error() == Some(2) {

                    relay_windows::process::start_daemon()?;

                    launched = true;
                }

                sleep(Duration::from_millis(60)).await;
            },
            Err(e) => return Err(e.into()),
        }
    }
}

pub async fn invoke(home: &Path, req: &Request, mut sink: impl FnMut(&str, &[u8]) -> Result<()>) -> Result<Value> {

    let mut pipe = connect(home).await.stage("UNAVAILABLE", "pipe.connect")?;

    // 旧后台不认识等待语义，必须在派发可能带副作用的调用之前拒绝。
    let wait;

    let wire = if req.op == "call_tool" && req.args["wait"] == true {

        wait = Request {
            op: "call_tool_wait".into(),
            ..req.clone()
        };

        &wait
    } else {

        req
    };

    Frame::json("request", wire)?.write(&mut pipe).await?;

    let mut parts = Parts::default();

    loop {

        let msg = Frame::read(&mut pipe).await.stage("OUTCOME_UNKNOWN", "pipe.receive")?;

        match msg.kind.as_str() {
            "stdout" | "stderr" => sink(&msg.kind, &msg.data)?,
            _ => {
                if let Some(v) = parts.push(msg)? {

                    return Ok(v);
                }
            },
        }
    }
}

pub async fn serve(home: PathBuf) -> Result<()> {

    let _lock = storage::lock(&home.join("controller.lock"))?;

    let sid = current_sid()?;

    let pipe = name(&home, &sid);

    let create = |first| {

        with_user_acl(&sid, |attributes| unsafe {

            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(&pipe, attributes)
        })
    };

    let mut listener = create(true)?;

    let state = Arc::new(Controller::new(home)?);

    state.watch_sessions();

    tokio::spawn(Controller::monitor(Arc::downgrade(&state)));

    let mut last = Instant::now();

    loop {

        tokio::select! {
            result=listener.connect()=>{
                result?;
                let channel=listener;
                listener=create(false)?;
                last=Instant::now();
                let state=state.clone();
                tokio::spawn(async move{
                    if let Err(e)=serve_one(&state,channel).await{
                        let _=storage::audit(&state.home,&format!("ipc: {e}"));
                    }
                });
            },
            _=sleep(Duration::from_secs(5))=>{
                if last.elapsed()>=Duration::from_secs(300)&&Arc::strong_count(&state)==1&&state.projects.empty(){break;}
            },
        }
    }

    Ok(())
}

async fn serve_one(state: &Arc<Controller>, mut pipe: NamedPipeServer) -> Result<()> {

    let first = tokio::time::timeout(Duration::from_secs(10), Frame::read(&mut pipe)).await??;

    ensure!(first.kind == "request", "缺少请求");

    let request: Request = first.decode_json()?;

    let cancel = CancellationToken::new();

    let (mut read, mut out) = tokio::io::split(pipe);

    let mut buf = [0];

    let monitor = async {

        let _ = read.read(&mut buf).await;

        cancel.cancel();
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel(8);

    let operation = async {

        let value = state.handle(&request, tx, cancel.clone()).await?;

        let bytes = serde_json::to_vec(&value)?;

        ensure!(bytes.len() <= MAX_RESULT, "结果超过本机上限");

        Ok::<_, anyhow::Error>(bytes)
    };

    tokio::pin!(operation, monitor);

    let result = loop {

        tokio::select! {
            biased;
            _=&mut monitor,if !cancel.is_cancelled()=>{},
            Some(frame)=rx.recv()=>{
                if Frame::write(&frame,&mut out).await.is_err(){cancel.cancel();rx.close();break operation.await;}
            },
            result=&mut operation=>break result,
        }
    };

    if cancel.is_cancelled() {

        return Ok(());
    }

    while let Some(frame) = rx.recv().await {

        frame.write(&mut out).await?;
    }

    match result {
        Ok(bytes) => {

            let mut data = &bytes[..];

            while data.len() > CHUNK {

                Frame::bytes("part", data[..CHUNK].to_vec()).write(&mut out).await?;

                data = &data[CHUNK..];
            }

            Frame::bytes("result", data.to_vec()).write(&mut out).await?;
        },
        Err(e) => {

            let fault = Fault::wrap(&e, "CONFIG", "controller", &request.id);

            let _ = storage::audit(&state.home, &format!("{} {} {}", request.id, fault.code, fault.stage));

            Frame::error(&fault).write(&mut out).await?;
        },
    }

    Ok(())
}
