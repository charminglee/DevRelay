#![cfg_attr(not(test), windows_subsystem = "windows")]

mod access;
mod bridge;
mod capture;
mod command;
mod config;
mod files;
mod journal;
mod page;
mod recording;
mod service;
mod session;
mod sse;
mod sync;
mod tray;
mod update;
mod verify;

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
    #[arg(long, hide = true)]
    apply_update: Option<String>,
    #[arg(long, hide = true, requires = "apply_update")]
    recover:      bool,
    #[arg(long, hide = true)]
    activation:   Option<String>,
}

#[tokio::main(worker_threads = 4)]

async fn main() -> Result<()> {
    if std::env::args_os()
        .skip(1)
        .any(|s| s == "--console" || s == "--help" || s == "--version")
    {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    let opts = Options::parse();

    let console = opts.console || opts.apply_update.is_some() || opts.activation.is_some();

    let result = run(opts).await;

    if !console && let Err(e) = &result {
        tray::report_error(&format!("{e:#}"));
    }

    result
}

async fn run(opts: Options) -> Result<()> {
    transport::init();

    let home = home(true)?;

    if let Some(id) = opts.apply_update.as_deref() {
        let result = update::apply(&home, id, opts.recover).await;

        if let Err(e) = &result {
            let _ = storage::audit(&home, &format!("update error {e:#}"));
        }

        return result;
    }

    let _lock = storage::lock(&home.join("instance.lock"))?;

    let pending = update::pending(&home)?;

    if let Some(id) = opts.activation.as_deref() {
        anyhow::ensure!(pending.as_deref() == Some(id), "更新标识已失效");
    } else if let Some(id) = pending.as_deref() {
        let guard = storage::lock(&home.join("update.lock")).context("正在更新，请稍后再试")?;

        drop(guard);

        return update::recover(&home, id);
    }

    // windows-rs 会跨捕获缓存工厂指针。保持进程 MTA，避免捕获线程退出后系统卸载其实现。
    windows_core::init_mta().context("无法初始化执行端 COM 环境")?;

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

    let _ = node.maintenance.mode.set(update::Mode {
        address,
        console: opts.console,
        no_discovery: opts.no_discovery,
    });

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
    tokio::spawn(node.clone().reap_updates());

    let gate = node.clone();

    let incoming = transport::incoming(listener, identity, move |id| {
        id == gate.id || gate.access.lock().unwrap().allowed(id)
    });

    node.log(&format!("listen {address}"));

    let tray = if !opts.console {
        let service = node.clone();

        let runtime = tokio::runtime::Handle::current();

        Some(std::thread::Builder::new().name("tray".into()).spawn(move || {
            let result = tray::run(&service, address, runtime);

            service.shutdown.cancel();

            result
        })?)
    } else {
        None
    };

    let server = Server::builder()
        .add_service(RelayServer::new(service::Endpoint(node.clone())))
        .serve_with_incoming(incoming);

    let result = tokio::select! {
        result=server=>result,
        _=tokio::signal::ctrl_c()=>Ok(()),
        _=node.shutdown.cancelled()=>Ok(()),
    };

    node.shutdown.cancel();

    for session in node.sessions().into_iter().filter(|s| s.active()) {
        if let Err(e) = session.end(&node, "shutdown").await {
            node.log(&format!("{} shutdown: {e}", session.epoch));
        }
    }

    if let Some(thread) = tray {
        thread.join().map_err(|_| anyhow::anyhow!("托盘线程异常退出"))??;
    }

    result?;

    Ok(())
}
