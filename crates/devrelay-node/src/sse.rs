use std::io;
use std::pin::Pin;

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Url};
use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use sse_stream::{Sse, SseStream};
use tokio_stream::{Stream, StreamExt};

type Events = Pin<Box<dyn Stream<Item=Result<Sse, sse_stream::Error>>+Send>>;

pub struct Legacy {
    client:   Client,
    endpoint: Url,
    events:   Events,
}

impl Legacy {
    pub async fn connect(client: Client, uri: &str) -> Result<Self> {

        let url = Url::parse(uri)?;

        let response = client
            .get(url.clone())
            .header("Accept", "text/event-stream")
            .send()
            .await?
            .error_for_status()?;

        ensure!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.starts_with("text/event-stream")),
            "旧版 SSE 需要 text/event-stream"
        );

        let mut events: Events = Box::pin(SseStream::from_bytes_stream(response.bytes_stream()));

        while let Some(event) = events.next().await {

            let event = event.map_err(|_| io::Error::other("SSE 解析失败"))?;

            if event.event.as_deref() != Some("endpoint") {

                continue;
            }

            let endpoint = url.join(event.data.context("SSE 缺少 endpoint")?.trim())?;

            ensure!(
                url.origin() == endpoint.origin() && endpoint.username().is_empty() && endpoint.password().is_none(),
                "SSE endpoint 必须与注册服务同源"
            );

            return Ok(Self {
                client,
                endpoint,
                events,
            });
        }

        anyhow::bail!("SSE 服务未返回 endpoint")
    }
}

impl Transport<RoleClient> for Legacy {
    type Error = io::Error;

    fn send(&mut self, item: TxJsonRpcMessage<RoleClient>) -> impl Future<Output=io::Result<()>>+Send+'static {

        let req = self.client.post(self.endpoint.clone()).json(&item);

        async move {

            let response = req.send().await.map_err(io::Error::other)?;

            if !response.status().is_success() {

                return Err(io::Error::other(format!("MCP POST {}", response.status())));
            }

            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {

        while let Some(item) = self.events.next().await {

            let event = item.ok()?;

            if !matches!(event.event.as_deref(), None | Some("message")) {

                continue;
            }

            if let Some(data) = event.data {

                if data.len() > relay_protocol::MAX_RESULT {

                    return None;
                }

                return serde_json::from_str(&data).ok();
            }
        }

        None
    }

    async fn close(&mut self) -> io::Result<()> {

        self.events = Box::pin(tokio_stream::empty());

        Ok(())
    }
}
