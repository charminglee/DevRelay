use std::io::{self, Read, Write};
use std::path::PathBuf;

use anyhow::{Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::{Args as Options, Parser, Subcommand};
use relay_core::config::{project_root, safe_relative};
use relay_core::error::Fault;
use relay_core::{Request, home};
use relay_protocol::MAX_FRAME;
use serde_json::{Value, json};

use crate::catalog::catalog;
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
    /// 读取当前项目的请求统计与各阶段耗时
    Stats,
    /// 开始或复用远程测试
    Start,
    /// 预览或执行镜像
    Sync {
        #[arg(long)]
        dry_run: bool,
    },
    /// 单次上传项目文件，默认保存到笔记本项目 .tmp 目录
    Upload {
        local_path:  PathBuf,
        remote_path: Option<PathBuf>,
        #[arg(long)]
        overwrite:   bool,
    },
    /// 单次下载项目文件，默认保存到台式机项目 .tmp 目录
    Download {
        remote_path: PathBuf,
        local_path:  Option<PathBuf>,
        #[arg(long)]
        overwrite:   bool,
    },
    /// 核对两端的受管文件，不写入目标
    Verify {
        #[arg(long)]
        mapping:  Option<String>,
        #[arg(long, requires = "mapping", help = "笔记本编辑器实际读取的绝对目录")]
        path:     Option<PathBuf>,
        #[arg(long, requires = "path", help = "实际目录对应的映射内子目录")]
        relative: Option<PathBuf>,
    },
    /// 直接查询或调用笔记本的下游 MCP 服务
    #[command(subcommand)]
    Tools(Tools),
    /// 调用 DevRelay 自身的只读文件、日志或窗口工具
    Observe {
        #[arg(value_parser = [
            "read_file","read_image","file_info","list_directory","search_files","search_content",
            "tail_file","read_changes","wait_for_content","batch_read","list_windows",
            "get_window_info","capture_window","capture_screen"
        ])]
        tool:  String,
        #[command(flatten)]
        input: JsonInput,
    },
    /// 仅获录屏授权后，在笔记本录制指定窗口或显示器
    #[command(subcommand)]
    Record(Record),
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
    Stop {
        #[arg(long, help = "仅结束指定代次的会话")]
        if_epoch: Option<String>,
        #[arg(long, help = "仅在没有执行中请求时停止")]
        if_idle:  bool,
    },
    #[command(hide = true)]
    Daemon,
}

#[derive(Subcommand)]

enum Record {
    /// 在后台录制无声 MP4，达到时长后自动停止
    #[command(group(clap::ArgGroup::new("target").required(true).args(["window_id", "display_id", "primary"])))]
    Start {
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new(), help = "list_windows 返回的窗口标识")]
        window_id:  Option<String>,
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new(), help = "list_windows 返回的显示器标识")]
        display_id: Option<String>,
        #[arg(long, help = "录制主屏幕")]
        primary:    bool,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=30), help = "每秒 1 至 30 帧，默认 15 帧")]
        fps:        Option<u32>,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=600), help = "录制 1 至 600 秒，默认 60 秒")]
        duration_s: Option<u32>,
    },
    /// 查看当前录屏进度或最近一次录屏结果
    Status,
    /// 停止录屏并保存，可用 download 下载返回的 remote_path
    Stop {
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new(), help = "仅停止指定的录屏")]
        recording_id: Option<String>,
    },
}

#[derive(Subcommand)]

enum Tools {
    /// 列出设备上注册的 MCP 服务
    Servers(Page),
    /// 列出指定服务的工具
    List {
        server: String,
        #[command(flatten)]
        page:   Page,
    },
    /// 查看下游工具的参数说明和 Schema
    Describe { server: String, tool: String },
    /// 传入 JSON 参数并同步返回原始 MCP 结果
    Call {
        server:  String,
        tool:    String,
        #[command(flatten)]
        input:   JsonInput,
        #[arg(long, help = "仅按同一工具明确给出的 wait 指令同步等待")]
        wait:    bool,
        #[arg(long, requires = "wait", value_name = "秒", value_parser = clap::value_parser!(u64).range(1..=3600),
              help = "收到 pending 后的总等待时限，默认 180 秒")]
        timeout: Option<u64>,
    },
}

#[derive(Options)]

struct Page {
    #[arg(long)]
    cursor: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=500))]
    limit:  Option<u32>,
}

#[derive(Options)]

struct JsonInput {
    #[arg(
        long,
        conflicts_with = "stdin",
        value_name = "JSON",
        help = "工具参数对象，省略时使用空对象"
    )]
    args:  Option<String>,
    #[arg(long, help = "从标准输入读取 UTF-8 JSON 对象")]
    stdin: bool,
}

impl JsonInput {
    fn parse(&self, stream: impl Read) -> Result<Value> {
        let mut buffer = String::new();

        let source = if self.stdin {
            stream.take(MAX_FRAME as u64 + 1).read_to_string(&mut buffer)?;

            ensure!(buffer.len() <= MAX_FRAME, "工具参数超出请求上限");

            buffer.as_str()
        } else {
            self.args.as_deref().unwrap_or("{}")
        };

        let value: Value = serde_json::from_str(source.trim_start_matches('\u{FEFF}'))?;

        ensure!(value.is_object(), "工具参数需要是 JSON 对象");

        Ok(value)
    }
}

impl Tools {
    fn request(&self) -> Result<Request> {
        match self {
            Self::Servers(page) | Self::List { page, .. } => {
                let mut args = json!({});

                if let Some(cursor) = &page.cursor {
                    args["cursor"] = json!(cursor);
                }

                if let Some(limit) = page.limit {
                    args["limit"] = json!(limit);
                }

                if let Self::List { server, .. } = self {
                    args["server"] = json!(server);

                    Ok(Request::new("list_tools", args))
                } else {
                    Ok(Request::new("list_servers", args))
                }
            },
            Self::Describe { server, tool } => Ok(Request::new("describe_tool", json!({"server":server,"tool":tool}))),
            Self::Call {
                server,
                tool,
                input,
                wait,
                timeout,
            } => {
                let arguments = input.parse(io::stdin().lock())?;

                let mut args = json!({"server":server,"tool":tool,"arguments":arguments});

                if *wait {
                    args["wait"] = json!(true);
                }

                if let Some(seconds) = timeout {
                    args["timeout_s"] = json!(seconds);
                }

                Ok(Request::new("call_tool", args))
            },
        }
    }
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
            Command::Stats => Request::new("stats", json!({})),
            Command::Start => Request::new("start", json!({})),
            Command::Upload {
                local_path,
                remote_path,
                overwrite,
            } => {
                let mut args = json!({"local_path":local_path,"overwrite":overwrite});
                if let Some(path) = remote_path {
                    args["remote_path"] = json!(path);
                }
                Request::new("upload_file", args)
            },
            Command::Download {
                local_path,
                remote_path,
                overwrite,
            } => {
                let mut args = json!({"remote_path":remote_path,"overwrite":overwrite});
                if let Some(path) = local_path {
                    args["local_path"] = json!(path);
                }
                Request::new("download_file", args)
            },
            Command::Sync { dry_run } => Request::new("sync", json!({"dry_run":dry_run})),
            Command::Verify {
                mapping,
                path,
                relative,
            } => {
                let mut args = json!({});

                if let Some(name) = mapping {
                    ensure!(!name.is_empty(), "映射名称不能为空");

                    args["mapping"] = json!(name);
                }

                if let Some(dir) = path {
                    relay_core::config::resolve(dir, None)?;

                    args["path"] = json!(dir);
                }

                if let Some(dir) = relative {
                    ensure!(safe_relative(dir), "--relative 需要映射内相对目录");

                    args["relative"] = json!(dir);
                }

                Request::new("verify", args)
            },
            Command::Tools(tools) => tools.request()?,
            Command::Observe { tool, input } => Request::new(tool, input.parse(io::stdin().lock())?),
            Command::Record(Record::Start {
                window_id,
                display_id,
                primary,
                fps,
                duration_s,
            }) => {
                let mut args = if *primary {
                    json!({"display_id":"primary"})
                } else if let Some(id) = window_id {
                    json!({"window_id":id})
                } else {
                    json!({"display_id":display_id})
                };

                if let Some(fps) = fps {
                    args["fps"] = json!(fps);
                }

                if let Some(seconds) = duration_s {
                    args["duration_s"] = json!(seconds);
                }

                Request::new("start_recording", args)
            },
            Command::Record(Record::Status) => Request::new("recording_status", json!({})),
            Command::Record(Record::Stop { recording_id }) => {
                let mut args = json!({});

                if let Some(id) = recording_id {
                    args["recording_id"] = json!(id);
                }

                Request::new("stop_recording", args)
            },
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
            Command::Stop { if_epoch, if_idle } => {
                let mut args = json!({});

                if let Some(epoch) = if_epoch {
                    ensure!(!epoch.is_empty(), "会话代次不能为空");

                    args["if_epoch"] = json!(epoch);
                }

                if *if_idle {
                    args["if_idle"] = json!(true);
                }

                Request::new(
                    if *if_idle || if_epoch.is_some() {
                        "stop_if"
                    } else {
                        "stop"
                    },
                    args,
                )
            },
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
                    Err(_) if matches!(self.cmd, Command::Status | Command::Tools(Tools::Servers(_))) => {
                        return Ok(req);
                    },
                    Err(e) => return Err(e),
                },
            };

            req.root = root.to_string_lossy().into_owned();
        }

        if let Command::Observe { tool, .. } = &self.cmd {
            ensure!(req.args.get("project_root").is_none(), "请通过 --project 指定项目");

            req.args["project_root"] = json!(req.root);

            let tools = catalog()?;

            let definition = tools
                .get(tool.as_str())
                .ok_or_else(|| Fault::new("INVALID_ARGUMENT", "observe", "未知观察工具"))?;

            definition
                .validator
                .validate(&req.args)
                .map_err(|e| Fault::new("INVALID_ARGUMENT", "observe", e.to_string()))?;

            req.args.as_object_mut().unwrap().remove("project_root");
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
        } else if request.op == "verify" && result["ok"] == false {
            Ok(1)
        } else if request.op == "call_tool" && result["isError"] == true {
            Ok(5)
        } else if request.args["wait"] == true
            && matches!(
                result["_meta"]["devrelay/wait"]["reason"].as_str(),
                Some("timeout" | "limit")
            )
        {
            Ok(124)
        } else {
            Ok(0)
        }
    }
}

#[cfg(test)]
#[path = "tests/cli.rs"]
mod tests;
