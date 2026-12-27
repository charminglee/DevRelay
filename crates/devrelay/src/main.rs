mod catalog;
mod cli;
mod controller;
mod ipc;
mod mcp;
mod session;
mod stats;
mod sync;
mod update;
mod wait;

use clap::Parser;
use relay_core::error::Fault;

#[tokio::main(worker_threads = 4)]

async fn main() {

    relay_protocol::transport::init();

    let args = cli::Args::parse();

    let code = match args.invoke().await {
        Ok(status) => status,
        Err(e) => {

            let fault = Fault::wrap(&e, "INVALID_ARGUMENT", "cli", "");

            if args.json {

                println!("{}", serde_json::json!({"kind":"error","error":fault}));
            } else {

                eprintln!("{fault}");
            }

            fault.exit_code()
        },
    };

    if code != 0 {

        std::process::exit(code);
    }
}
