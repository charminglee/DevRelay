pub mod discovery;
pub mod identity;
pub mod transport;
pub mod update;

use anyhow::{Context, Result, ensure};
use prost::Message;
use relay_core::Request;
use relay_core::error::Fault;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;

pub mod rpc {

    tonic::include_proto!("devrelay.v1");
}

pub use rpc::Frame;
use rpc::relay_client::RelayClient;

pub const CHUNK: usize = 256 * 1024;

pub const MAX_FRAME: usize = 4 * 1024 * 1024;

pub const MAX_RESULT: usize = 32 * 1024 * 1024;

impl Frame {
    pub fn bytes(kind: &str, data: Vec<u8>) -> Self {

        Self {
            kind: kind.to_owned(),
            data,
        }
    }

    pub fn json(kind: &str, value: &impl Serialize) -> Result<Self> {

        Ok(Self::bytes(kind, serde_json::to_vec(value)?))
    }

    pub fn decode_json<T: DeserializeOwned>(&self) -> Result<T> {

        Ok(serde_json::from_slice(&self.data)?)
    }

    pub fn error(fault: &Fault) -> Self {

        Self::json("error", fault).expect("serializable fault")
    }

    pub async fn read<R: AsyncRead+Unpin>(r: &mut R) -> Result<Self> {

        let size = r.read_u32_le().await? as usize;

        ensure!(size <= MAX_FRAME, "本地消息超出上限");

        let mut buf = vec![0; size];

        r.read_exact(&mut buf).await?;

        Ok(Self::decode(&buf[..])?)
    }

    pub async fn write<W: AsyncWrite+Unpin>(&self, w: &mut W) -> Result<()> {

        let buf = self.encode_to_vec();

        ensure!(buf.len() <= MAX_FRAME, "本地消息超出上限");

        w.write_u32_le(buf.len() as u32).await?;

        w.write_all(&buf).await?;

        Ok(())
    }
}

pub type Output = mpsc::Sender<Result<Frame, tonic::Status>>;

pub async fn finish(tx: &Output, value: &Value) -> Result<()> {

    let result = serde_json::to_vec(value)?;

    ensure!(result.len() <= MAX_RESULT, "结果超过 32 MiB");

    let mut bytes = &result[..];

    while bytes.len() > CHUNK {

        tx.send(Ok(Frame::bytes("part", bytes[..CHUNK].to_vec()))).await?;

        bytes = &bytes[CHUNK..];
    }

    tx.send(Ok(Frame::bytes("result", bytes.to_vec()))).await?;

    Ok(())
}

#[derive(Default)]

pub struct Parts(Vec<u8>);

impl Parts {
    pub fn push(&mut self, frame: Frame) -> Result<Option<Value>> {

        match frame.kind.as_str() {
            "error" => Err(frame.decode_json::<Fault>()?.into()),
            "part" | "result" => {

                ensure!(self.0.len() + frame.data.len() <= MAX_RESULT, "响应超过 32 MiB");

                self.0.extend_from_slice(&frame.data);

                if frame.kind == "result" {

                    Ok(Some(serde_json::from_slice(&self.0)?))
                } else {

                    Ok(None)
                }
            },
            kind => anyhow::bail!("非预期响应 {kind}"),
        }
    }
}

pub struct Exchange {
    pub send: mpsc::Sender<Frame>,
    pub recv: tonic::Streaming<Frame>,
}

impl Exchange {
    pub async fn open(channel: Channel, req: &Request) -> Result<Self> {

        let (send, rx) = mpsc::channel(8);

        send.send(Frame::json("request", req)?).await?;

        let recv = RelayClient::new(channel)
            .exchange(ReceiverStream::new(rx))
            .await?
            .into_inner();

        Ok(Self { send, recv })
    }

    pub async fn next(&mut self) -> Result<Frame> {

        let frame = self.recv.message().await?.context("远程连接已结束，未收到终态")?;

        if frame.kind == "error" {

            return Err(frame.decode_json::<Fault>()?.into());
        }

        Ok(frame)
    }

    pub async fn result(&mut self) -> Result<Value> {

        let mut parts = Parts::default();

        loop {

            if let Some(v) = parts.push(self.next().await?)? {

                return Ok(v);
            }
        }
    }
}

pub async fn call(channel: Channel, req: &Request) -> Result<Value> {

    Exchange::open(channel, req).await?.result().await
}
