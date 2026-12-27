mod access;
mod bridge;
mod command;
mod config;
mod files;
mod journal;
mod page;
mod service;
mod session;
mod sse;
mod sync;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use relay_core::{home, storage};
use relay_protocol::identity::Identity;
use relay_protocol::rpc::relay_server::RelayServer;
use relay_protocol::{discovery, transport};
use tokio::net::TcpListener;
use tonic::transport::Server;

use crate::service::Node;

#[derive(Parser)]
#[command(version, about = "DevRelay 执行端")]

struct Options {
    #[arg(long)]
    bind:         Option<SocketAddr>,
    #[arg(long)]
    no_discovery: bool,
    #[arg(long)]
    console:      bool,
    #[arg(long, requires = "console")]
    pair:         bool,
}

#[tokio::main(worker_threads = 4)]

async fn main() -> Result<()> {

    let opts = Options::parse();

    transport::init();

    let home = home(true)?;

    let _lock = storage::lock(&home.join("instance.lock"))?;

    let config = config::Config::load(&home)?;

    let identity = Identity::load(&home)?;

    let addr = opts
        .bind
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], config.node.port)));

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("无法监听 {addr}"))?;

    let address = listener.local_addr()?;

    let node = Arc::new(Node::new(home, identity.id())?);

    let _announce = if config.node.discovery && !opts.no_discovery && !address.ip().is_loopback() {

        discovery::announce(address.port(), &node.id)
            .map_err(|e| node.log(&format!("discovery: {e}")))
            .ok()
    } else {

        None
    };

    if opts.console {

        println!("DevRelayNode {} {address} {}", relay_core::VERSION, node.id);

        if opts.pair {

            println!("PAIR {}", node.access.lock().unwrap().open()?);
        }
    }

    tokio::spawn(node.clone().reap());

    let gate = node.clone();

    let incoming = transport::incoming(listener, identity, move |id| gate.access.lock().unwrap().allowed(id));

    node.log(&format!("listen {address}"));

    Server::builder()
        .add_service(RelayServer::new(service::Endpoint(node)))
        .serve_with_incoming_shutdown(incoming, async {

            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;

    Ok(())
}
