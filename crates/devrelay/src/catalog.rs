use std::collections::BTreeMap;

use anyhow::Result;
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::json;

pub struct Definition {
    pub tool:      Tool,
    pub validator: jsonschema::Validator,
}

pub fn catalog() -> Result<BTreeMap<&'static str, Definition>> {
    let mut tools = BTreeMap::new();

    let mut reads = Vec::new();

    let mut add = |name: &'static str, description: &'static str, fields: &[&str]| -> Result<()> {
        let mut props = serde_json::Map::new();

        let mut required = Vec::new();

        let mut field = |item: &str| {
            let key = item.trim_end_matches('?');

            if key == item {
                required.push(key.to_owned());
            }

            let schema = match key {
                "project_root" => json!({"type":"string","minLength":1,"description":"台式机上的项目绝对目录"}),
                "args" => json!({"type":"array","items":{"type":"string"}}),
                "arguments" => json!({"type":"object"}),
                "paths" | "patterns" => json!({
                    "type":"array","minItems":1,"maxItems":if key=="paths" {16} else {32},
                    "uniqueItems":true,"items":{"type":"string","minLength":1}
                }),
                "from_end" => json!({"type":"boolean","default":false,"description":"无游标时从当前文件末尾开始"}),
                "timeout_ms" if name == "wait_for_content" => {
                    json!({"type":"integer","minimum":1,"maximum":300000,"default":30000})
                },
                "requests" if name == "batch_read" => json!({
                    "type":"array","minItems":1,"maxItems":16,"items":{"oneOf":reads}
                }),
                "timeout_s" if name == "call_tool" => json!({"type":"integer","minimum":1,"maximum":3600}),
                "fps" => json!({"type":"integer","minimum":1,"maximum":30,"default":15}),
                "duration_s" => json!({"type":"integer","minimum":1,"maximum":600,"default":60}),
                "overwrite" => json!({"type":"boolean","default":false,"description":"允许替换内容不同的目标文件"}),
                "dry_run" | "map_paths" | "if_idle" | "wait" => json!({"type":"boolean"}),
                "limit" => json!({"type":"integer","minimum":1,"maximum":500}),
                "timeout_s" | "line_count" | "start_line" => {
                    json!({"type":"integer","minimum":1,"maximum":4294967295u64})
                },
                "path_origin" => json!({"type":"string","enum":["remote","local"],"default":"remote"}),
                _ => json!({"type":"string","minLength":1}),
            };

            props.insert(key.to_owned(), schema);
        };

        if matches!(name, "get_status" | "list_servers") {
            field("project_root?");

            field("device?");
        } else {
            field("project_root");
        }

        for item in fields {
            field(item);
        }

        if matches!(
            name,
            "list_servers" | "list_tools" | "list_directory" | "search_files" | "search_content" | "list_windows"
        ) {
            field("cursor?");

            field("limit?");
        }

        if name != "verify" && (fields.contains(&"path") || fields.contains(&"paths")) {
            field("path_origin?");
        }

        let mut schema = json!({"type":"object","properties":props,"required":required,"additionalProperties":false});

        if name == "start_recording" {
            schema["oneOf"] = json!([{"required":["window_id"]},{"required":["display_id"]}]);
        }

        if matches!(
            name,
            "file_info" | "read_file" | "tail_file" | "list_directory" | "search_files" | "search_content"
        ) {
            props.remove("project_root");

            required.retain(|key| key != "project_root");

            reads.push(json!({
                "type":"object","required":["tool","arguments"],"additionalProperties":false,
                "properties":{"tool":{"const":name},"arguments":{
                    "type":"object","properties":props,"required":required,"additionalProperties":false
                }}
            }));
        }

        let validator = jsonschema::validator_for(&schema)?;

        let read_only = matches!(
            name,
            "get_status"
                | "stats"
                | "verify"
                | "list_servers"
                | "read_file"
                | "tail_file"
                | "read_changes"
                | "wait_for_content"
                | "batch_read"
                | "read_image"
                | "list_directory"
                | "search_files"
                | "search_content"
                | "file_info"
                | "list_windows"
                | "get_window_info"
                | "capture_window"
                | "capture_screen"
                | "recording_status"
        );

        let tool = Tool::new(name, description, schema.as_object().unwrap().clone())
            .with_annotations(ToolAnnotations::new().read_only(read_only));

        tools.insert(name, Definition { tool, validator });

        Ok(())
    };

    add("get_status", "按需查询配对设备与远程项目状态。不会启动测试。", &[])?;

    add(
        "begin_test",
        "仅当用户明确要求在笔记本测试时使用。镜像项目，执行启动脚本或复用已有会话。",
        &[],
    )?;

    add(
        "end_test",
        "由创建会话的一方结束项目。if_epoch 指定开始时的代次，if_idle=true 时有调用则拒绝。",
        &["if_epoch?", "if_idle?"],
    )?;

    add("stats", "查询项目最近一轮测试的耗时、调用、失败和同步统计。", &[])?;

    add(
        "verify",
        "只读完整核对同步目录。指定 mapping 和远程 path 可校验实际联接，可用 relative 指定映射下的子目录。",
        &["mapping?", "path?", "relative?"],
    )?;

    add(
        "sync",
        "按映射单向覆盖，删除目标多余项。首次使用先传 dry_run=true 检查范围。",
        &["dry_run?"],
    )?;

    add(
        "upload_file",
        "在就绪会话中单次上传项目文件，默认保存到笔记本项目 .tmp。禁止写同步目录，仅返回校验和路径等元数据。",
        &["local_path", "remote_path?", "overwrite?"],
    )?;
    add(
        "download_file",
        "在就绪会话中单次下载远程项目文件，默认保存到台式机项目 .tmp。禁止写同步目录，仅返回校验和路径等元数据。",
        &["remote_path", "local_path?", "overwrite?"],
    )?;
    add(
        "run",
        "同步后在笔记本执行一次命令并等待结束。程序名与独立参数分开传入。",
        &["program", "args", "timeout_s?", "map_paths?"],
    )?;

    add(
        "list_servers",
        "列出笔记本上的 MCP 服务注册和连接状态，不会启动服务。",
        &[],
    )?;

    add("list_tools", "连接指定笔记本 MCP 服务并列出工具。", &["server"])?;

    add(
        "describe_tool",
        "读取下游工具的真实 Schema 和说明。",
        &["server", "tool"],
    )?;

    add(
        "call_tool",
        "同步后调用下游工具。wait=true 可按显式指令继续同一工具的 wait，默认等待 180 秒。未知结果不可重放。",
        &["server", "tool", "arguments", "wait?", "timeout_s?"],
    )?;

    add(
        "read_file",
        "读取远程文本，行号从 1 开始。按 next_line 继续。默认 UTF-8，可指定 GBK。",
        &["path", "start_line?", "line_count?", "encoding?"],
    )?;

    add(
        "tail_file",
        "读取末尾若干行（默认 50），可将 cursor 交给单文件增量读取继续跟踪。",
        &["path", "line_count?", "encoding?"],
    )?;

    add(
        "read_changes",
        "读取多份日志新增的完整行，按任一字面量过滤。原样传回 cursor 续读，注意截断、轮转与缺失。",
        &["paths", "cursor?", "patterns?", "from_end?", "limit?", "encoding?"],
    )?;

    add(
        "wait_for_content",
        "同步等待任一日志新增完整行命中任一字面量，返回命中内容与 cursor。默认等待 30 秒。",
        &[
            "paths",
            "patterns",
            "cursor?",
            "from_end?",
            "limit?",
            "encoding?",
            "timeout_ms?",
        ],
    )?;

    add(
        "read_image",
        "以 MCP 图片形式读取远程图像，原文件最多 8 MiB。",
        &["path"],
    )?;

    add("list_directory", "分页列出笔记本目录。", &["path"])?;

    add(
        "search_files",
        "按 glob 搜索远程文件，递归跳过链接。",
        &["path", "glob"],
    )?;

    add(
        "search_content",
        "按字面值搜索远程文本，返回文件、行号和匹配片段。",
        &["path", "text", "glob?", "encoding?"],
    )?;

    add("file_info", "读取远程文件类型、大小和最后修改时间。", &["path"])?;

    add(
        "batch_read",
        "按顺序执行最多 16 项只读文件操作。各项传 tool 和 arguments，结果逐项报告。",
        &["requests"],
    )?;

    add("list_windows", "仅获准观察笔记本时列出当前桌面可见窗口。", &[])?;

    add(
        "get_window_info",
        "查询指定窗口的位置、所属进程和响应状态。",
        &["window_id"],
    )?;

    add(
        "capture_window",
        "仅获授权后截取一次指定窗口，不发送输入。",
        &["window_id"],
    )?;

    add(
        "capture_screen",
        "仅获授权后截取一次指定显示器，默认主屏幕。",
        &["display_id?"],
    )?;

    add(
        "start_recording",
        "仅在用户明确授权录屏后使用。指定 window_id 或 display_id，主屏用 primary。后台录制无声 MP4，默认 15 帧/秒，60 秒后自动停止。",
        &["window_id?", "display_id?", "fps?", "duration_s?"],
    )?;

    add(
        "recording_status",
        "查询当前会话的录屏进度或最近一次录屏结果。录制结束后可用 download_file 下载 remote_path。",
        &[],
    )?;

    add(
        "stop_recording",
        "停止当前会话的录屏并保存 MP4。建议传入开始时返回的 recording_id 防止误停。用 download_file 下载 remote_path。",
        &["recording_id?"],
    )?;

    Ok(tools)
}
