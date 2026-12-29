---
name: devrelay-testing
description: 仅当用户明确要求把这次测试放到笔记本、通过 DevRelay 远程验证，或诊断 DevRelay 本身时使用。通过单个 DevRelay MCP 或 CLI 管理测试会话、单向镜像、同步命令和远程游戏工具。普通开发、只说“测试一下”或上次曾用笔记本都不触发远程执行。
---

# DevRelay 远程测试

只切换用户明确指定的本轮测试。台式机继续编辑、构建源项目和操作 Git。不要全局改写命令、切换已有 MCP 地址或自行通过 SSH 执行业务。远程失败时保留本机原状，说明受阻步骤。结束后下一次未指定设备的测试仍在本机。

## 开始前

1. 在台式机确认项目根的 `devrelay.toml`。MCP 的 `project_root` 传这个绝对目录。CLI 在项目内向上查找配置，或在子命令前加 `--project <根>`。
2. 用 `get_status` 核实设备、项目和现有会话。Magpie 路由时工具可能带 `devrelay__` 前缀。使用实际公开的同一个 DevRelay 服务。
3. 初次使用或映射改变时，先用 `sync(dry_run=true)` 查看即将删除和覆盖的内容。同步映射只由台式机写向笔记本，目标独有文件会被删除。仅映射的安装目录、专用存档、编辑器生成物和测试日志应在覆盖范围外或受排除保护。范围违背用户意图时先停止。
4. 阅读启动和清理脚本，尤其是自动启动游戏、重置世界或保存工程的步骤。`begin_test` 会先同步并运行准备脚本。检查返回的工作目录、就绪状态和 `reused`。仅当 `reused=false` 时由本轮负责常规结束。

## 执行

- 远程终端操作只通过 `devrelay run <程序> [参数...]` 或 MCP `run`。程序和参数数组分开传。仅同步等待，按原始退出码判断，注意截断标记。需要 PowerShell 时显式传 `pwsh -NoProfile -NonInteractive -Command` 和单个脚本参数。
- 游戏 MCP 走 `list_servers → list_tools → describe_tool → call_tool`。按实际 Schema 构造 `server`、`tool`、`arguments`，保留项目根。没有 `remote_mcdk`、`remote_ugcaskq`。不要调用台式机同名游戏服务。
- 保存后可以直接执行。DevRelay 等待本批同步完成。必要时手动 `sync`。核对磁盘文件和游戏中实际加载的版本，不能仅凭批次号判定热更成功。
- 就绪会话内单次收发临时输入和结果，优先用 `upload_file(project_root, local_path, remote_path?)` 或 `download_file(project_root, remote_path, local_path?)`。省略目标写入接收端项目的 `.tmp/`。目标须在同步映射外。确认替换时才传 `overwrite=true`，核对 `verified`、`bytes`、`skipped`。工具缺失时检查两端版本和 MCP 工具列表，避免手工分段传十六进制内容。
- 文件工具默认使用笔记本路径。传台式机路径时同时传 `path_origin="local"`。先用 `search_content` 按字面值找线索，再用 `read_file` 按行读上下文。结果未完时继续 `next_line` 或 `next_cursor`。窗口与截图只在获得对应授权后使用。
- 仅在明确授权的范围内录屏。用 `start_recording` 指定一个 `window_id` 或 `display_id` 及所需 `duration_s`。保存 `recording_id`，用 `recording_status` 查看进度。结束或取消时用原标识调用 `stop_recording`，核对 `state`、`reason` 和 `warning`。需要视频时在就绪会话内用 `download_file` 取回 `remote_path`。窗口失效时禁止扩大到桌面。
- 遇到 `SYNC_BLOCKED`，看具体路径、占用、排除与权限。受阻期间仍可读取日志。连接失败先重连再查状态。遇到 `OUTCOME_UNKNOWN`，先查远端日志、游戏状态或可观测副作用，不能盲目补发。区分协议失败、业务 `isError`、`pending` 和实际断言失败。

## 游戏验证

**网易 MC**　沿用项目的 MCDK 测试流程。启动前核实笔记本工作目录、`.mcdev.json`、专用世界和 `reset_world`。准备脚本若启动游戏，须先在脚本内核验。配置有误或不确定会不会重置存档时不要启动。可用 `devrelay run mcdk games` 核对安装，禁止用无参数的 `mcdk` 探测。按实际工具版本选择后台窗口选项，MCDK 桥与命令共用远程工作目录。先取新增错误基线，用已有测试入口分别检查客户端与服务端结构化结果。改脚本或资源后，按实际支持的重载方式复验。手机端另报。

**和平精英 UGC**　核实编辑器当前工程和项目要求的子模式。若支持 `ue_pie`，先查 `status`。处理 `alert` 和 `next`，用工具实际返回的玩家标识。按项目需要启动 PIE、热更或重启，分别看 DS 权威状态和客户端表现，在各自日志中查 `[LuaException]`。只做静态检查时无需启动 PIE。测试结束恢复本次改变的环境，关闭本轮创建的 PIE。不要默认保存或反向同步编辑器产物。

## 收尾

优先按游戏约定清理本次创建的资源。即使业务失败或取消，也要尝试结束本轮创建的 DevRelay 会话，调用 `end_test` 或 `devrelay stop`，再检查状态。借用的项目保持运行，除非用户明确要求停止。清理失败时告知需人工处理的残留。报告设备、工作目录、测试版本、断言、证据和未覆盖项，区分工具连通、模拟验证和游戏实测。
