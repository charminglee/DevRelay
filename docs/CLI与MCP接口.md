# CLI 与 MCP 接口

[返回技术架构](技术架构.md) · [配置与同步](配置与同步.md) · [通信协议与会话](通信协议与会话.md)

本页对应 v0.2.0 的命令与 30 个 MCP 工具。台式机既有的本地终端和游戏 MCP 保持原样。接入步骤和实测覆盖见[快速入门](../README.md)与[联测记录](联测记录.md)。

## 1. CLI

所有命令示例在台式机的 pwsh 中输入，假定 `devrelay` 已加入 PATH。用 `devrelay --version` 检查本地 CLI 版本。项目命令默认从当前目录向上查找 `devrelay.toml`，也可在子命令前传 `--project <绝对目录>`。设备命令用 `--device <别名>` 指定，未传时取生效配置。运行中的项目不允许通过参数临时换机。`run`、普通 `sync`、`upload`、`download`、`observe`、`record` 和除 `tools servers` 外的游戏工具命令要求存在活动项目，未开始时返回 `NO_ACTIVE_TEST`。

| 命令 | 输入及含义 | 成功时返回 |
| --- | --- | --- |
| `devrelay discover` | 在局域网搜寻 3 秒 | 设备候选地址、名字、版本。空列表正常 |
| `devrelay pair <host:port> --name legion` | 选已发现地址或手填，也可传 `--fingerprint` 指定已核对指纹。一次性码只从标准输入读取 | 设备别名和已验证身份 |
| `devrelay devices` / `devrelay unpair <别名>` | 列出或撤销本地信任，Node 托盘也可撤销 | 设备或撤销结果 |
| `devrelay status` | 无项目时查询设备，存在项目时附带项目状态 | 连接、资源、项目、最后确认批次、故障和恢复信息 |
| `devrelay stats` | 查询本地控制进程记录的项目统计 | 最近一轮的请求数、失败数、同步量、耗时分布和近期明细 |
| `devrelay sync --dry-run` | 无活动会话也允许，读取映射与两端清单，不启动钩子或写入目标 | `plans` 按映射列出发送、创建、删除、改名和保护项，另附数量与计划字节数 |
| `devrelay verify [--mapping 名称] [--path 远程目录] [--relative 子目录]` | 只读完整核对受管文件，可同时核对编辑器实际目录 | `ok`、`totals`、`plans` 和可选的 `path_check` |
| `devrelay start` | 创建或复用项目会话 | `epoch`、`state`、`reused`、`remote_workdir`、`batch` |
| `devrelay upload <local_path> [remote_path] [--overwrite]` | 上传单个项目文件 | 两端绝对路径、长度、摘要、校验结果、跳过标记和耗时 |
| `devrelay download <remote_path> [local_path] [--overwrite]` | 下载单个项目文件 | 同上传 |
| `devrelay sync` | 活动项目手动完整核对并增量覆盖 | 批次、差异计数、实际传输字节、耗时 |
| `devrelay run [--timeout 秒] [--raw-paths] [--] 程序 [参数…]` | 在 Node 工作目录同步执行 | 标准输出、错误输出及原始退出码 |
| `devrelay tools servers` | 查询配对设备注册的 MCP 服务 | 分页服务清单 |
| `devrelay tools list 服务名` | 按需连接指定服务 | 分页工具清单 |
| `devrelay tools describe 服务名 工具名` | 查询下游工具定义 | 真实 Schema 和说明 |
| `devrelay tools call 服务名 工具名 [--args JSON] [--stdin] [--wait] [--timeout 秒]` | 调用下游工具，按需同步等待结果 | 下游 MCP 的原始结果对象 |
| `devrelay observe 工具名 [--args JSON] [--stdin]` | 直接调用 DevRelay 文件、日志或窗口观察工具 | 对应的只读结果 |
| `devrelay record start 目标 [--fps 帧率] [--duration-s 秒]` | 目标选 `--window-id 标识`、`--display-id 标识` 或 `--primary` | 收到首帧后返回 `recording_id`、尺寸、帧率与远端路径 |
| `devrelay record status` | 查询本会话当前或最近一次录屏 | 状态、帧数、录制耗时及停止原因 |
| `devrelay record stop [--recording-id 标识]` | 提前结束并等待 MP4 保存 | 停止结果、`remote_path` 和字节数 |
| `devrelay stop [--if-epoch 代次] [--if-idle]` | 无条件时停止整个项目，也可指定停止条件 | 关闭原因、清理结果、是否已停止 |
| `devrelay mcp` | 在本机提供 stdio MCP Server 给 Magpie | stdout 仅协议消息 |
| `devrelay update-node [--package 路径]` | 默认读取控制端同目录的 `DevRelayNode.exe`。可指定独立 EXE 或所在目录，也兼容旧版 ZIP 和 JSON 清单 | 更新前后版本、检查结果与回滚状态 |

### CLI 和 MCP 混用示例

在 MC 项目根运行以下命令。假设该项目在笔记本已有 `.mcdev.json`，测试世界和启动钩子已核实。预览、开始、执行、停止属于同一项目。使用示例中的终端命令验证远程工作目录后，可由 Magpie 继续调用下文的游戏工具。

```powershell
devrelay --json status
devrelay --json sync --dry-run
$session = devrelay --json start | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw '会话启动失败' }
devrelay run --timeout 30 pwsh -NoProfile -NonInteractive -Command Get-Location
```

如果此时调用 `list_servers` 和 `list_tools`，传入相同的台式机项目根即可使用该会话。手动核对用 `devrelay sync`。前面的步骤失败时不要继续启动游戏。

测试结束或中途失败，由创建会话的一方负责收尾。`--if-epoch` 校验启动时的代次，会话已更换或结束时报 `STALE_SESSION`。`--if-idle` 要求没有在途请求，自动等待期间也视为忙碌。准备中或不满足空闲条件时报 `BUSY`，请检查原会话再处理。不带条件的 `stop` 会取消在途操作，重复停止已结束的项目是安全的。

```powershell
if ($session.reused -eq $false) {
    devrelay stop --if-epoch $session.epoch --if-idle
    devrelay --json status
}
```

### 录屏与下载

截图和录屏均使用 `windows-capture`。在笔记本的交互式桌面上运行 Node，并确保系统支持 Windows Graphics Capture 和所需的媒体编码器。仅按授权选择窗口或显示器，`observe list_windows` 会返回窗口的 `window_id` 和显示器的 `display_id`。指定窗口失效时不会改录桌面。

录屏从就绪会话启动，不另行触发镜像。默认 15 帧/秒、60 秒自动停止，帧率范围 1–30，时长范围 1–600 秒，实际采集帧数受画面更新与机器负载影响。每台 Node 同时只处理一次截图或录屏，忙碌时返回 `BUSY`。录制期间可执行测试命令和游戏工具。录屏会阻止空闲回收和 `stop --if-idle`，直接结束项目会同时停止录制。

状态依次为 `idle`、`starting`、`recording`、`stopped`，失败时为 `failed`。用启动时的 `recording_id` 停止，传错标识会返回 `STALE_RECORDING`，重复停止同一段录屏会返回已保存的结果。同步受阻时仍可查询或停止。手动停止、达到时长和目标失效的 `reason` 分别为 `stop`、`duration` 和 `source_lost`。窗口关闭、最小化或尺寸变化时会尝试保留已录部分，请检查 `warning`。

视频以无声 H.264 MP4 保存在笔记本工作目录的 `.tmp/recording-<标识>.mp4`，该目录应在同步映射外。等待 `state=stopped` 后，在就绪会话内用 `devrelay download <remote_path>` 或 MCP `download_file` 取回。视频保留在笔记本上，按需清理。示例见[录制测试窗口](../README.md#录制测试窗口)。

### 下游工具直调与同步等待

`tools servers` 和 `tools list` 可加 `--cursor 游标`、`--limit 项数`。`tools call` 和 `observe` 都可以用 `--args` 或 `--stdin` 传入参数，两者互斥，省略时使用 `{}`。参数必须为 UTF-8 JSON 对象，标准输入支持多行。本地请求帧上限为 4 MiB，包含参数之外的协议字段。下游参数放在 `tools call` 的 JSON 对象里，DevRelay 的等待开关放在命令选项里。

`observe` 使用下方工具表中从 `read_file` 到 `capture_window` 的诊断工具名，项目根通过 `--project` 或当前目录传入。它不会启动下游服务，也不接受 `run` 或 `call_tool`。完成升级后，若旧控制进程仍在运行，自动等待和条件停止会被拒绝，避免按旧版语义直接派发或停止。升级步骤见[快速入门](../README.md)。

```powershell
devrelay tools servers
devrelay tools list ugcaskq --limit 50
devrelay tools describe ugcaskq ue_pie
devrelay --json tools call ugcaskq ue_pie --args '{"action":"status"}'
```

确认当前工程、子模式以及 PIE 空闲状态后，可用下列命令启动一局。`timeout_ms` 属于游戏工具，外层 `--timeout` 控制首次响应之后的等待。

```powershell
@{
    action = 'start'
    submode_id = 1016
    timeout_ms = 45000
} | ConvertTo-Json -Compress | devrelay --json tools call ugcaskq ue_pie --stdin --wait --timeout 240
```

默认原样返回首次结果。CLI 的 `--wait` 对应 MCP `call_tool` 的 `wait=true`，两者遵循相同规则。

- 从 `structuredContent` 读取状态。缺失或为 null 时可接收唯一一段 `text` 类型的 JSON 正文。只有 `status="pending"`、`next.kind="call"`、`next.tool` 与原工具相同且 `next.arguments.action="wait"` 时，才把 `next.arguments` 传给原服务的原工具。若 `next.server` 存在，必须与原服务相同。每次等待使用新的请求号，并绑定原项目和代次。
- `isError=true`、正文含错误、`outcome="unknown"`、`partial` 或不符合等待条件时立即返回。若有 `alert`，须满足 `system="available"`、`blocking=false`，且 `guidance` 为空或为 `continue`。不会代为确认弹窗、执行其他动作或重发原操作。
- `--timeout` 或 `timeout_s` 仅在启用等待时可用，范围 1 至 3600 秒，默认 180 秒。时限从首次响应后起算，最多再发 120 次等待。达到时限或次数上限时保留最后的 `pending`，`_meta["devrelay/wait"]` 附 `reason`（`timeout` 或 `limit`）和 `attempts`。取消在途等待可能另需短暂收尾。原操作仍可能在游戏中执行，请核对状态后再决定后续操作。

### 单次收发项目文件

要求两端均支持 `file_transfer` 且项目处于 `ready`。无需配置映射。操作不启动镜像、不改变同步批次、不创建监听，也不会删除目标目录的其他文件。

```powershell
devrelay --json upload .tmp/tracks.npz
devrelay --json download .tmp/result.json .tmp/review/result.json
```

- `local_path` 相对台式机项目根，`remote_path` 相对笔记本的 `test.remote_workdir`。也可传各自根目录内的绝对路径。仅收发单个普通文件，拒绝上级路径、链接、目录联接、设备名和数据流。省略目标时使用接收端的 `.tmp/<源文件名>`，自动创建父目录。
- 目标必须在接收端所有 `sync=true` 映射之外，含排除项。映射覆盖整个项目时需先调整映射范围。内容相同会跳过文件数据传输。内容不同默认返回 `ALREADY_EXISTS`，仅明确需要替换时传 `--overwrite` 或 `overwrite=true`。传输期间检测到目标内容改变则返回 `TARGET_CHANGED`。
- 复用会话连接，每块至多 256 KiB。接收端先写同目录临时文件，回读校验长度和 BLAKE3，再原子移动到目标。校验失败返回 `VERIFY_FAILED`。上传发出提交后若失去确认，返回 `OUTCOME_UNKNOWN`，先核对目标再决定是否重试。
- 成功结果含 `success`、`local_path`、`remote_path`、`bytes`（源文件大小）、`blake3`、`duration_ms`、`verified` 和 `skipped`。MCP 只返回元数据，文件内容不经过模型。校验仅确认字节一致，资源格式和编辑器回存需另行验证。

### 核对镜像与编辑器目录

`verify` 与 `sync --dry-run` 均可在会话开始前使用。`verify` 会完整核对所有 `sync=true` 的映射，`--mapping` 可限定其中一项。`--path` 必须与 `--mapping` 一起使用，值是笔记本上的绝对目录。`--relative` 仅与 `--path` 一起使用，指定该映射下的相对子目录，默认比较映射根。

```powershell
devrelay --json verify
devrelay --json verify --mapping src --path 'C:\Editor\UGCProjects\MyGame' --relative MyGame
```

例如 `src` 映射到 `D:\Test\src`，第二条命令会检查编辑器目录是否指向 `D:\Test\src\MyGame`。目录联接按实际路径比较，目标必须仍在映射内。`path_check` 给出 `actual`、`expected`、`resolved` 和 `matches`。文件盘点范围仍为整个所选映射，不按编辑器目录缩小。

`totals` 中的 `local_files`、`remote_files` 是两端受管文件数，`matched`、`missing`、`modified`、`unexpected` 分别统计匹配、目标缺失、内容变化和目标多出的文件。`plans` 保留各映射的具体差异。`ok=true` 要求没有待覆盖的差异，指定实际路径时还要通过路径核验。映射不存在或没有启用同步时报 `INVALID_MAPPING`。文件一致性仅说明磁盘状态，游戏内版本还要通过下游工具或日志确认。

### 读取请求统计

```powershell
$stats = devrelay --json stats | ConvertFrom-Json
$stats | Select-Object epoch, calls, failures, bytes, sync_ms, mean_ms, p50_ms, p95_ms, window
$stats.recent | Select-Object operation, batch, queue_ms, sync_ms, forward_ms, downstream_ms, total_ms, error, error_stage
```

`stats` 查询本地控制进程最近一轮项目会话的内存记录，结束后仍可查询，开启新代次后重新计数。无记录时返回 `NO_ACTIVE_TEST`。记录对象是按项目分发的请求，包含自动同步和每次下游等待。查询统计本身不计入调用数。

- `calls`、`failures`、`total_ms`、`sync_ms`、`bytes`、`mean_ms` 是本轮累计值或均值。`bytes` 为同步文件内容量，不含清单和日志。`by_operation` 按操作汇总。`p50_ms` 和 `p95_ms` 只取最近至多 1024 个请求的总耗时，`window` 为实际样本数。
- `recent` 按新到旧列出至多 32 条记录。`queue_ms` 为项目锁等待，`sync_ms` 为同步阶段，`forward_ms` 为转发阶段。`command_ms` 为节点子进程耗时，`downstream_ms` 为下游 MCP 调用耗时，可能为空。后两项已包含在转发耗时中。`total_ms` 由控制进程计量，不含 CLI 启动和本机输出时间。
- `shared_sync` 表示本次复用了已确认的同步结果，`manifest_reused` 表示使用了已缓存的清单。`sync` 明细按实际可用字段列出 `source_scan_ms`、`target_scan_ms`、`verification_ms`、`transfer_ms`、`commit_ms`，以及两端重新计算与复用的摘要数量、`manifest_bytes` 和文件差异计数。两端并行扫描时，两项扫描耗时会重叠。传输阶段还包含序列化和远端等待。`error` 和 `error_stage` 在可用时分别给出错误码和失败阶段。

### 参数、流与错误

- `run` 识别到程序名或参数分隔符 `--` 后停止解析自己的选项。`devrelay run mcdk run --background` 中的 `--background` 属于 MCDK。远程终端命令统一走 `run`，没有全局命令拦截和旧名 `exec`。
- 传输程序名和独立参数数组，不拼接命令串。带空格路径、中文、空参数和引号必须往返一致。需要 shell 特性时显式调用 `pwsh`，由调用者负责引用。工作目录取项目配置，继承笔记本当前用户环境，不复制台式机环境变量。
- CLI 加 `--raw-paths` 或 MCP 设 `map_paths=false` 可关闭本次完整路径参数转换。已知源路径命中时按最长前缀转换。任意 JSON、脚本文本或含内嵌参数的字符串保持原样。
- `run --timeout` 为正整数秒，省略时无执行超时，计时从 Node 启动命令起算。同步、网络和取消分别报告阶段。默认不交互，不支持后台任务、任务 ID 和伪终端。
- 普通 `run` 实时透传两个字节流，正常结束即返回子进程原始退出码。对接 PowerShell 的项目脚本宜明确输出 UTF-8，避免中文乱码。其他命令默认面向人显示，加全局 `--json` 后只输出一个 UTF-8 结果。`run` 搭配 `--json` 时改为按行输出带 `stream`、`seq`、`data_base64` 的事件和最后一条终态。`mcp` 不使用该选项。
- 管理命令成功或空列表返回 0，`verify` 核对不一致返回 1，配置或参数问题 2，未连接、未认证或版本不兼容 3，会话或同步受阻 4，其他执行错误（含 `INVALID_MAPPING`）或下游 `isError=true` 返回 5，超时或自动等待达到次数上限返回 124，结果未知 125，主动取消 130。子进程也可能返回相同数字，自动化用末条事件的 `kind` 判别 `exit` 与 `error`。命令行语法解析错误由 clap 直接报告在 stderr，可能没有 JSON 事件。
- `tools call` 有效返回的 `pending`、`partial` 和弹窗信息可能仍为退出码 0，需检查正文。`observe wait_for_content` 超时看 `timed_out`，`batch_read` 逐项检查 `ok`，这两类正常返回均不会因条件未满足或某一项读取失败而自动改为非零退出码。
- 统一错误含 `code`、`message`、`stage`、`request_id`、`retryable`、`outcome`，可带 `details`。`outcome` 取 `not_started / failed / unknown`，`retryable` 只说明同类请求能否再次尝试。结果未知不能自动重试。

```json
{
  "kind": "error",
  "error": {
    "code": "SYNC_BLOCKED",
    "message": "目标文件被编辑器占用，本次工具调用未发送。",
    "stage": "sync.commit",
    "request_id": "example-42",
    "retryable": true,
    "outcome": "not_started",
    "details": {"mapping": "project", "path": "Asset/UI/Test.uasset"}
  }
}
```

## 2. 统一 MCP 入口

Magpie 只增加一个启动命令 `devrelay mcp`。台式机前端是 MCP Server，笔记本 Node 是 MCP Client。两者之间复用 DevRelay 请求协议。Node 本地维护下游服务配置，台式机不必注册 `remote_mcdk` 或 `remote_ugcaskq`，也不需要把游戏服务端口直接开放给局域网。

### 工具表

项目工具都需要 `project_root: string`，值为台式机绝对目录，只有 `get_status`、`list_servers` 可省略。无活动项目时可查询状态和服务注册清单、读取上次统计、预览同步、核对文件、开始会话或执行幂等停止。下表省略共同字段。标有 `?` 的参数可选，字符串参数不能为空。

`list_servers`、`list_tools`、`list_directory`、`search_files`、`search_content` 和 `list_windows` 接受 `cursor?: string`、`limit?: integer`，返回 `items`、`next_cursor`，默认 100 项、最多 500 项，末页游标为空。日志工具使用独立的 `cursor` 续读语义，见下文。

| 工具 | 其他输入 | 返回与副作用 |
| --- | --- | --- |
| `begin_test` | 无 | 初始化或复用，返回与 `start` 相同的项目状态 |
| `end_test` | `if_epoch?: string`、`if_idle?: boolean` | 可按指定代次和空闲条件停止。省略条件时停止整个项目并返回清理结果，适用于同步受阻状态 |
| `get_status` | `project_root` 可省略，`device?: string` | 在线、版本、资源、项目与同步状态。查询不刷新空闲计时 |
| `stats` | 无 | 当前控制进程里最近一轮项目会话的累计值、耗时分布和明细 |
| `verify` | `mapping?: string`、`path?: string`、`relative?: string` | 只读核对文件与可选的实际目录。出现差异时检查 `ok=false` 和 `plans` |
| `upload_file` | `local_path: string`、`remote_path?: string`、`overwrite?: boolean` | 单次上传到笔记本，返回校验结果和文件元数据 |
| `download_file` | `remote_path: string`、`local_path?: string`、`overwrite?: boolean` | 单次下载到台式机，返回同上 |
| `sync` | `dry_run?: boolean` | 实际同步或无写入预览，与 CLI 共用计划 |
| `run` | `program: string`、`args: string[]`、`timeout_s?: integer`、`map_paths?: boolean` | 与 CLI 同一执行器。完成时返回 `exit_code`、`stdout`、`stderr`、`duration_ms` 和截断标记 |
| `list_servers` | `project_root` 可省略，`device?: string` | 注册名、传输方式、作用域、状态、最近错误。不启动服务，不返回凭据 |
| `list_tools` | `server: string` | 按需连接，返回工具名与说明 |
| `describe_tool` | `server: string`、`tool: string` | 返回原工具输入 Schema、可用的输出 Schema、说明与注解 |
| `call_tool` | `server: string`、`tool: string`、`arguments: object`、`wait?: boolean`、`timeout_s?: integer` | 等待同步并校验参数，调用指定工具并按需收取后续结果。默认只调用一次 |
| `read_file` | `path: string`、`start_line?: integer`、`line_count?: integer`、`encoding?: string` | 文本与实际行范围，行号从 1 开始，附下一行及截断标记 |
| `tail_file` | `path: string`、`line_count?: integer`、`encoding?: string` | 末尾若干行、单文件续读游标、`partial` 和 `truncated`，默认 50 行 |
| `read_changes` | `paths: string[]`、`cursor?: string`、`patterns?: string[]`、`from_end?: boolean`、`limit?: integer`、`encoding?: string` | 按路径读取新增完整行，返回 `items` 和新 `cursor` |
| `wait_for_content` | 与 `read_changes` 相同，`patterns` 必填，另有 `timeout_ms?: integer` | 同步等待任一文件匹配任一字面量，超时返回 `timed_out=true` 和新游标 |
| `read_image` | `path: string` | 以 MCP 图片内容返回实际格式与字节，不把图片当纯文本 |
| `list_directory` | `path: string` | 目录项、类型、大小和修改时间 |
| `search_files` | `path: string`、`glob: string` | 符合条件的远程路径列表 |
| `search_content` | `path: string`、`text: string`、`glob?: string`、`encoding?: string` | 按字面值查找，返回文件、行号与匹配片段 |
| `file_info` | `path: string` | 类型、大小、修改时间、链接标志 |
| `batch_read` | `requests: object[]` | 按输入顺序执行 1 至 16 项只读操作，返回逐项结果 `results` |
| `capture_screen` | `display_id?: string` | 指定显示器或主屏幕的图片、分辨率和采集时间 |
| `list_windows` | 无 | 当前登录用户桌面的可见顶层窗口、窗口标识、标题、PID |
| `get_window_info` | `window_id: string` | 标题、PID、进程名、位置、尺寸、最小化和响应状态 |
| `capture_window` | `window_id: string` | 指定窗口图片或明确的捕获失败原因 |
| `start_recording` | `window_id` 与 `display_id` 二选一，主屏用 `display_id="primary"`，可选整数 `fps` 和 `duration_s` | 在笔记本后台录制，返回 `recording_id` |
| `recording_status` | 无 | 当前会话的录屏状态、`frames`、`duration_ms`，结束后可查结果 |
| `stop_recording` | `recording_id?: string` | 结束录屏，成功后返回 `remote_path` 和 `bytes` |

`run`、`call_tool` 以及需要首次启动项目级服务的工具发现操作必须先等待同步。同一批并发请求可复用已确认的同步结果。已缓存的只读描述、远程文件读取、系统状态与观察工具不经同步，便于排查阻塞。配对、撤销、更新由 CLI 或 Node 设置操作，不隐式挂在测试开始阶段。

### 双端日志与增量等待

下面从笔记本工作目录下两份日志的末尾开始观察。先保存游标，再触发测试操作，可以保留操作结束前已写入的日志。请将示例路径替换为当前场次的实际文件名。

```powershell
$logs = @('logs/client.log', 'logs/server.log')
$base = @{
    paths = $logs
    from_end = $true
} | ConvertTo-Json -Compress | devrelay --json observe read_changes --stdin | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw '读取初始游标失败' }

# 在这里触发需要观察的操作
$page = @{
    paths = $logs
    cursor = $base.cursor
    patterns = @('[LuaException]', 'DRSHOP READY', 'DRSHOP SOLD')
    timeout_ms = 30000
} | ConvertTo-Json -Compress | devrelay --json observe wait_for_content --stdin | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw '读取日志失败' }
$page.items | Select-Object path, offset, text
$page | Select-Object timed_out, truncated, missing, reset
```

- `paths` 接受 1 至 16 条不重复的路径。`patterns` 接受 1 至 32 个不重复的非空字符串，区分大小写，按字面量匹配。省略 `read_changes` 的 `patterns` 时返回全部新增完整行。`wait_for_content` 的 `timeout_ms` 为 1 至 300000 毫秒，默认 30000 毫秒。
- 首次默认从头读取。`from_end=true` 跳过当前已有完整行，已有游标时忽略此选项。把上次响应的 `cursor` 原样传回，保持路径集合、顺序和编码一致。游标记录各文件位置，单条记录的 `offset` 是原文件的字节偏移，`text` 去掉行尾换行。多个文件的结果不按时间戳合并排序。
- 即使 `items` 为空，也要保留最新的 `cursor`。未命中的完整行已被消费，改用其他过滤条件无法借同一游标回看旧行。`limit` 默认为 100，范围 1 至 500，所有文件共用一页，命中行文本合计最多 256 KiB。`truncated=true` 表示还有数据可查，传新游标继续读取。单行过长会报错。
- `missing` 列出暂不存在的文件。等待期间文件出现后可以继续读取。文件被替换、截断或游标附近内容发生变化时，从头读取并将该路径列入 `reset`。文件识别依赖文件标识、长度和游标前最多 64 字节的摘要，无法发现所有历史内容改写。
- `tail_file` 读取末尾若干行。`truncated=true` 表示省略了更早的内容，`partial=true` 表示末行没有写完。其 `cursor` 可交给只包含该文件的 `read_changes` 或 `wait_for_content`。未写完的行只在尾读时展示已解码部分，增量读取会等到行尾写入后再返回整行。

### 批量只读操作

每项只传 `tool` 和 `arguments`，共用外层的 `project_root`。支持 `file_info`、`read_file`、`tail_file`、`list_directory`、`search_files`、`search_content`。不允许嵌套批量调用、等待、传图或执行命令。参数不符合 Schema 时整批拒绝，实际读取时单项失败仍继续后续项。各项按顺序读取，期间文件可能变化。

```powershell
$batch = @{
    requests = @(
        @{
            tool = 'file_info'
            arguments = @{ path = 'logs/client.log' }
        }
        @{
            tool = 'tail_file'
            arguments = @{
                path = 'logs/server.log'
                line_count = 20
            }
        }
    )
} | ConvertTo-Json -Compress -Depth 8 | devrelay --json observe batch_read --stdin | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw '批量读取失败' }
foreach ($entry in $batch.results) {
    if ($entry.ok) { $entry.result } else { $entry.error }
}
```

### 结果和限制

1. **MCP 保真**。先尝试保留工具的 `content`、`structuredContent`、`isError`、`_meta` 和图片 MIME 类型。外层 `call_tool` 不声明与各下游输出冲突的固定输出 Schema。接入层元数据使用独立命名空间，不改下游正文。不能保真的内容明确报不兼容，不静默丢弃图片或伪造成功。
2. **失败分层**。协议格式错误按 MCP 协议返回。DevRelay 同步或执行故障用 `isError=true` 和统一错误对象。下游工具业务失败按原结果透传。`run` 的非零退出码保留在结果内，标为工具执行失败并与网络中断区分。工具发来 `pending`、`partial` 或弹窗信息仍需按下游语义处理。
3. **输出大小**。MCP 命令默认各保留最后 256 KiB，标明截断、接收字节数和编码错误，完整长日志建议由项目落在镜像外，再用 `search_content` 和 `read_file` 定位。文件单次文本上限 256 KiB，图片原始字节上限 8 MiB。留意 `next_line` 和 `truncated`。聚合结果另有 32 MiB 限制，Magpie 与上游客户端可能另设上限。
4. **文件与窗口**。文件和日志诊断默认使用 `path_origin="remote"`，接受笔记本盘符绝对路径或相对远程工作目录的路径。明确传 `path_origin="local"` 时须给出台式机上能命中映射的绝对路径。批量读取按子项设置来源，`verify` 的 `path` 始终为远程绝对目录。文本默认根据 BOM 判断编码，没有 BOM 时用 UTF-8，可显式传 `encoding="GBK"` 等编码。递归搜索跳过链接。窗口标识绑定本次登录桌面和进程身份，复用或过期时报错。只在用户允许的范围内观察，默认优先游戏工具，现有 Computer Use 授权约定仍然有效，只有显式录屏会持续采集。观察和录屏都不抢焦点、操作输入或写入剪贴板。
5. **系统状态**。按需返回设备名、地址、往返延迟、CPU、内存、各 GPU 利用率、显存、项目盘剩余空间、电源及活动项目数。单位为毫秒、字节和百分比，附采样时间。驱动不支持则返回空值和原因，不以零代替。无历史采样服务。

### 下游服务生命周期

按 [MCP 初始化与能力协商](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)、[传输规范](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 和 [工具规范](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) 实现。参考基线为 2025-11-25，实际版本与双方协商。以工具调用为第一版边界，不承诺任意下游提示词、资源订阅或客户端采样能力。

- `list_servers` 只枚举注册与连接状态。第一次需要工具时启动或连接，初始化成功后枚举清单，处理分页、变更通知与缓存失效。连接失败先尝试一次重新连接。调用可能已经产生副作用时只恢复连接，不重复投递。
- stdio 服务的工作目录由项目决定，连接键包含项目和会话代次。stdout 专供协议，stderr 用于诊断。HTTP 使用 Node 本地配置，支持 Streamable HTTP，旧版 HTTP+SSE 用独立适配并单独验证。`scope="device"` 表示该地址指向共享端点，客户端连接和状态仍按项目持有。
- 项目停止时释放其连接引用。只回收 Node 创建且归该项目所有的桥接进程，不按进程名批量终止游戏、其他项目或已有编辑器。下游取消按能力转发，无法证明操作已停止时保留未知状态。

## 3. DevRelay Skill 的执行约定

仅在明确要求使用笔记本时进入本流程。普通开发、Git 和未指定设备的后续测试保持本地。v0.2.0 沿用现有 Skill 流程。

1. 确认项目根和目标设备，检查 `get_status`。首次使用新映射先查看 `sync(dry_run=true)` 的删除范围。显式开启后记录是否复用。另一 Agent 已开的共享会话不应被借用者擅自结束。
2. 终端操作走 `devrelay run` 或 MCP `run`，游戏操作走 `list_servers → list_tools → describe_tool → call_tool`。服务连接失败先重连，始终禁止本机回退。远程命令只同步执行。
3. 每次修改后由 DevRelay 确保文件就绪。游戏内是否热更新由原有 Skill 和项目规则判断。若有疑问，核对已加载模块版本、资源效果或本轮日志。不能把磁盘摘要当游戏内状态。
4. 按业务入口完成验证，保留异常、复现步骤、目标实例和版本证据。结束本次创建的会话，即使测试失败也要尝试收尾。借用者仅释放自己的工作，项目所有权由调用方约定，不增加会话 ID 或引用计数接口。

### MC 验收路径

开始前确认笔记本当前 `.mcdev.json` 中的目标世界、`reset_world`、模组目录、游戏路径和 MCP 开关。若 `before_test` 会启动游戏，项目脚本须在启动前完成核验。配置不明或有误重置风险时先停止。按原 Skill 使用后台启动参数避免抢鼠标，MCDK 桥和启动命令使用同一远程工作目录。

先取错误日志基线，再调用项目已有测试入口。例中表达式仅用于连通性检查，不能判定业务通过。

```powershell
$project = 'E:\MCMod\Mod\MyProject\ADanceOfRedAndBlue'
@{
    code = '1 + 1'
    is_client = $true
    direct_return = $true
} | ConvertTo-Json -Compress | devrelay --project $project tools call mcdk execute_code --stdin
```

区分客户端和服务端，优先看结构化返回。失败或异常时再补日志。检查自动热更，必要时重载资源。JSON UI 优先用调试器，视觉效果才截图，性能报告用远程文件工具读取。游戏输入只在明确需要并获授权时按原 Skill 操作。桌面版通过不代表手机端通过。

### UGC 验收路径

核对编辑器当前工程。按 `ue_skill` 与项目约定进行实机验证。简单静态检查不自动启用 PIE。无限基因法则通常用子模式 1002，具体以项目规则为准，DevRelay 不硬编码此值。

```powershell
$project = 'E:\GPUGC\the_law_of_infinite_genes'
devrelay --project $project tools call ugcaskq ue_pie --args '{"action":"status"}'
```

先处理 `alert` 和 `next`。保留会话、DS、玩家标识和各自日志路径。只使用工具实际返回的玩家标识。Lua 修改后按能否热更选择重载或重启 PIE。分别核对 DS 权威状态和客户端表现，用 `search_content` 在对应日志中查 `[LuaException]`。调用已发送不等于断言通过。按需验证多人或弱网操作，测试完恢复改动并关闭本次 PIE。涉及编辑器写入时先判断目标是否属于可覆盖镜像，不默认保存或回传资源。
