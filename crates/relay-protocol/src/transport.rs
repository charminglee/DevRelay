use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, ensure};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::timeout;
use tokio_rustls::server::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::{Channel, Endpoint};
use tower::service_fn;

use crate::identity::{Device, Identity, fingerprint};

pub type Connection = TlsStream<TcpStream>;

const HANDSHAKE: Duration = Duration::from_secs(6);

pub fn init() {

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

// 握手前只交换公开证书。必须在 TLS 内证明持有对应私钥，已配对设备还需匹配持久化指纹。
async fn exchange_cert(stream: &mut TcpStream, local: &Identity) -> Result<CertificateDer<'static>> {

    stream.set_nodelay(true)?;

    stream.write_all(b"DR01").await?;

    stream.write_u32(local.cert.len().try_into()?).await?;

    stream.write_all(&local.cert).await?;

    let mut magic = [0; 4];

    stream.read_exact(&mut magic).await?;

    ensure!(&magic == b"DR01", "不兼容的 DevRelay 握手");

    let len = stream.read_u32().await? as usize;

    ensure!((1..=8192).contains(&len), "无效证书长度");

    let mut cert = vec![0; len];

    stream.read_exact(&mut cert).await?;

    Ok(cert.into())
}

async fn accept(mut stream: TcpStream, local: Arc<Identity>, permitted: impl Fn(&str) -> bool) -> Result<Connection> {

    let peer = exchange_cert(&mut stream, &local).await?;

    ensure!(permitted(&fingerprint(&peer)), "未配对");

    let mut roots = RootCertStore::empty();

    roots.add(peer.clone())?;

    let verifier = WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()?;

    let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![local.cert.clone()], local.private_key())?;

    config.alpn_protocols = vec![b"h2".to_vec()];

    let tls = TlsAcceptor::from(Arc::new(config)).accept(stream).await?;

    ensure!(
        tls.get_ref().1.peer_certificates().and_then(|c| c.first()) == Some(&peer),
        "客户端证书不符"
    );

    Ok(tls)
}

pub fn incoming(
    listener: TcpListener,
    local: Arc<Identity>,
    permitted: impl Fn(&str) -> bool+Send+Sync+'static,
) -> ReceiverStream<std::io::Result<Connection>> {

    let (tx, rx) = mpsc::channel(16);

    let permits = Arc::new(Semaphore::new(32));

    let permitted = Arc::new(permitted);

    tokio::spawn(async move {

        loop {

            let result = tokio::select! {
                r=listener.accept()=>r,
                _=tx.closed()=>break,
            };

            let Ok((socket, _)) = result else {

                tokio::time::sleep(Duration::from_millis(100)).await;

                continue;
            };

            let Ok(permit) = permits.clone().try_acquire_owned() else {

                continue;
            };

            let (local, permitted, tx) = (local.clone(), permitted.clone(), tx.clone());

            tokio::spawn(async move {

                let _permit = permit;

                if let Ok(Ok(tls)) = timeout(HANDSHAKE, accept(socket, local, |id| permitted(id))).await {

                    let _ = tx.send(Ok(tls)).await;
                }
            });
        }
    });

    ReceiverStream::new(rx)
}

async fn secure(local: Arc<Identity>, device: Device) -> Result<TokioIo<tokio_rustls::client::TlsStream<TcpStream>>> {

    let mut stream = TcpStream::connect(&device.address).await?;

    let peer = exchange_cert(&mut stream, &local).await?;

    ensure!(fingerprint(&peer) == device.fingerprint, "执行端证书不匹配，已拒绝连接");

    let mut roots = RootCertStore::empty();

    roots.add(peer.clone())?;

    let mut config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_client_auth_cert(vec![local.cert.clone()], local.private_key())?;

    config.alpn_protocols = vec![b"h2".to_vec()];

    let tls = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("devrelay.local")?, stream)
        .await?;

    ensure!(
        tls.get_ref().1.peer_certificates().and_then(|c| c.first()) == Some(&peer),
        "服务端证书不符"
    );

    Ok(TokioIo::new(tls))
}

pub async fn connect(local: Arc<Identity>, device: Device) -> Result<Channel> {

    let connector = service_fn(move |_| secure(local.clone(), device.clone()));

    // 自定义 connector 已经完成双向 TLS，Endpoint 不再包第二层 TLS。
    Ok(Endpoint::from_static("http://devrelay.local")
        .connect_timeout(HANDSHAKE)
        .http2_keep_alive_interval(Duration::from_secs(5))
        .keep_alive_timeout(Duration::from_secs(10))
        .connect_with_connector(connector)
        .await?)
}
