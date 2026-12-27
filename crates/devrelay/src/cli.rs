use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::{Parser, Subcommand};
use relay_core::config::project_root;
use relay_core::error::Fault;
use relay_core::{Request, home};
use serde_json::json;

use crate::ipc;

#[derive(Parser)]
#[command(name = "devrelay", version, about = "在配对的笔记本上运行项目测试")]

pub struct Args {
    #[arg(long, help = "输出 JSON。run 使用逐行事件")]
    pub json: bool,
    #[arg(long, help = "台式机项目根目录")]
    project:  Option<PathBuf>,
    #[arg(long, help = "已配对的设备别名")]
    device:   Option<String>,
    #[command(subcommand)]
    cmd:      Command,
}

#[derive(Subcommand)]

enum Command {
    /// 启动统一的 stdio MCP 服务
    Mcp,
    /// 发现同一局域网内的执行端
    Discover,
    /// 输入执行端显示的指纹和一次性配对码
    Pair {
        address:     String,
        #[arg(long)]
        name:        String,
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// 列出已信任的设备
    Devices,
    /// 撤销配对
    Unpair { name: String },
    /// 查询设备和当前项目状态
    Status,
    /// 开始或复用远程测试
    Start,
    /// 预览或执行镜像
    Sync {
        #[arg(long)]
        dry_run: bool,
    },
    /// 在笔记本工作目录同步运行程序
    Run {
        #[arg(long, value_name = "秒")]
        timeout:   Option<u64>,
        #[arg(long)]
        raw_paths: bool,
        #[arg(required=true,num_args=1..,trailing_var_arg=true,allow_hyphen_values=true)]
        command:   Vec<String>,
    },
    /// 向已配对设备推送执行端，默认使用同目录的 DevRelayNode.exe
    UpdateNode {
        #[arg(long)]
        package: Option<PathBuf>,
    },
    /// 停止当前项目的远程测试
    Stop,
    #[command(hide = true)]
    Daemon,
}

fn input(prompt: &str) -> Result<String> {

    eprint!("{prompt}");

    io::stderr().flush()?;

    let mut value = String::new();

    io::stdin().read_line(&mut value)?;

    Ok(value.trim().to_owned())
}

impl Args {
    fn request(&self) -> Result<Request> {

        let mut req = match &self.cmd {
            Command::Discover => Request::new("discover", json!({})),
            Command::Pair {
                address,
                name,
                fingerprint,
            } => {

                let fp = match fingerprint {
                    Some(s) => s.clone(),
                    None => input("请核对并输入笔记本上的 SHA-256 指纹 > ")?,
                };

                let code = input("一次性配对码 > ")?;

                Request::new(
                    "pair",
                    json!({"address":address,"name":name,"fingerprint":fp,"code":code}),
                )
            },
            Command::Devices => Request::new("devices", json!({})),
            Command::Unpair { name } => Request::new("unpair", json!({"name":name})),
            Command::Status => Request::new("status", json!({})),
            Command::Start => Request::new("start", json!({})),
            Command::Sync { dry_run } => Request::new("sync", json!({"dry_run":dry_run})),
            Command::Run {
                timeout,
                command,
                raw_paths,
            } => Request::new(
                "run",
                json!({
                    "program":command[0],"args":&command[1..],"timeout_s":timeout,"map_paths":!raw_paths
                }),
            ),
            Command::UpdateNode { package } => {

                let source = match package {
                    Some(path) => std::path::absolute(path)?,
                    None => std::env::current_exe()?.with_file_name(relay_protocol::update::NAME),
                };

                Request::new("update", json!({"package":source}))
            },
            Command::Stop => Request::new("stop", json!({})),
            Command::Daemon | Command::Mcp => unreachable!(),
        };

        req.device = self.device.clone().unwrap_or_default();

        if !matches!(
            self.cmd,
            Command::Discover
                | Command::Pair { .. }
                | Command::Devices
                | Command::Unpair { .. }
                | Command::UpdateNode { .. }
        ) {

            let root = match &self.project {
                Some(p) => project_root(p, true)?,
                None => match project_root(&std::env::current_dir()?, false) {
                    Ok(p) => p,
                    Err(_) if matches!(self.cmd, Command::Status) => return Ok(req),
                    Err(e) => return Err(e),
                },
            };

            req.root = root.to_string_lossy().into_owned();
        }

        Ok(req)
    }

    pub async fn invoke(&self) -> Result<i32> {

        let home = home(false)?;

        if matches!(self.cmd, Command::Mcp) {

            crate::mcp::serve(home).await?;

            return Ok(0);
        }

        if matches!(self.cmd, Command::Daemon) {

            ipc::serve(home).await?;

            return Ok(0);
        }

        let request = self.request()?;

        let run = request.op == "run";

        let mut seq = 0u64;

        let call = ipc::invoke(&home, &request, |kind, bytes| {

            ensure!(run, "未预期的输出");

            if self.json {

                seq += 1;

                println!(
                    "{}",
                    json!({"stream":kind,"seq":seq,"data_base64":STANDARD.encode(bytes)})
                );
            } else if kind == "stdout" {

                let mut stream = io::stdout().lock();

                stream.write_all(bytes)?;

                stream.flush()?;
            } else {

                let mut stream = io::stderr().lock();

                stream.write_all(bytes)?;

                stream.flush()?;
            }

            Ok(())
        });

        let result = tokio::select! {
            result=call=>result?,
            _=tokio::signal::ctrl_c()=>return Err(Fault::new("CANCELLED","cli","操作已取消").into()),
        };

        if self.json {

            println!("{result}");
        } else if !run {

            println!("{}", serde_json::to_string_pretty(&result)?);
        }

        if run {

            if !self.json && result["output_complete"] == false {

                eprintln!("DevRelay 已确认退出码，部分远程输出未能完整返回。");
            }

            Ok(result["exit_code"]
                .as_i64()
                .ok_or_else(|| Fault::new("OUTCOME_UNKNOWN", "run", "没有退出码"))? as i32)
        } else {

            Ok(0)
        }
    }
}
