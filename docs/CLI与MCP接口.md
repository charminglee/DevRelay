# CLI 与 MCP 接口

[返回技术架构](技术架构.md) · [配置与同步](配置与同步.md) · [通信协议与会话](通信协议与会话.md)

本页对应 0.1.0 的命令与 19 个 MCP 工具。台式机既有的本地终端和游戏 MCP 保持原样。接入步骤和实测覆盖见[快速入门](../README.md)与[联测记录](联测记录.md)。

## 1. CLI

所有示例在台式机的 pwsh 中输入。项目命令默认从当前目录查找项目根，也可在子命令前传 `--project <绝对目录>`。设备命令用 `--device <别名>` 指定，未传时取生效配置。运行中的项目不允许通过参数临时换机。`run`、普通 `sync` 和游戏工具调用要求存在活动项目，未开始时返回 `NO_ACTIVE_TEST`。

| 命令 | 输入及含义 | 成功时返回 |
| --- | --- | --- |
| `devrelay discover` | 在局域网搜寻 3 秒 | 设备候选地址、名字、版本。空列表正常 |
| `devrelay pair <host:port> --name legion` | 选已发现地址或手填，也可传 `--fingerprint` 指定已核对指纹。一次性码只从标准输入读取 | 设备别名和已验证身份 |
| `devrelay devices` / `devrelay unpair <别名>` | 列出或撤销本地信任，Node 托盘也可撤销 | 设备或撤销结果 |
| `devrelay status` | 无项目时查询设备，存在项目时附带项目状态 | 连接、资源、项目、最后确认批次、故障和恢复信息 |
| `devrelay sync --dry-run` | 无活动会话也允许，读取映射与两端清单，不启动钩子或写入目标 | `plans` 按映射列出发送、创建、删除、改名和保护项，另附数量与计划字节数 |
| `devrelay start` | 创建或复用项目会话 | `state`、`reused`、`remote_workdir`、`batch` |
| `devrelay sync` | 活动项目手动完整核对并增量覆盖 | 批次、差异计数、实际传输字节、耗时 |
| `devrelay run [--timeout 秒] [--] 程序 [参数…]` | 在 Node 工作目录同步执行 | 标准输出、错误输出及原始退出码 |
| `devrelay stop` | 停止该项目，允许重复调用 | 关闭原因、清理结果、是否已停止 |
| `devrelay mcp` | 在本机提供 stdio MCP Server 给 Magpie | stdout 仅协议消息 |
| `devrelay update-node [--package 路径]` | 默认读取控制端同目录的 `DevRelayNode.exe`。可指定独立 EXE 或所在目录，也兼容旧版 ZIP 和 JSON 清单 | 更新前后版本、检查结果与回滚状态 |

### CLI 和 MCP 混用示例

在 MC 项目根运行以下命令。假设该项目在笔记本已有 `.mcdev.json`，测试世界和启动钩子已核实。预览、开始、执行、停止属于同一项目。使用示例中的终端命令验证远程工作目录后，可由 Magpie 继续调用下文的游戏工具。

```powershell
devrelay --json status
devrelay --json sync --dry-run
devrelay start
devrelay run --timeout 30 pwsh -NoProfile -NonInteractive -Command Get-Location
```

如果此时调用 `list_servers` 和 `list_tools`，传入相同的台式机项目根即可使用该会话。手动核对用 `devrelay sync`。测试结束或中途失败，由开启会话的一方执行 `devrelay stop`，再用 `devrelay --json status` 检查清理结果。前面的步骤失败时不要继续启动游戏。

### 参数、流与错误

- `run` 识别到程序名或参数分隔符 `--` 后停止解析自己的选项。`devrelay run mcdk run --background` 中的 `--background` 属于 MCDK。用户选择的远程执行入口只有 `run`，没有全局命令拦截和旧名 `exec`。
- 传输程序名和独立参数数组，不拼接命令串。带空格路径、中文、空参数和引号必须往返一致。需要 shell 特性时显式调用 `pwsh`，由调用者负责引用。工作目录取项目配置，继承笔记本当前用户环境，不复制台式机环境变量。
- CLI 加 `--raw-paths` 或 MCP 设 `map_paths=false` 可关闭本次完整路径参数转换。已知源路径命中时按最长前缀转换。任意 JSON、脚本文本或含内嵌参数的字符串保持原样。
- `--timeout` 为正整数秒，省略时无执行超时，计时从 Node 启动命令起算。同步、网络和取消分别报告阶段。默认不交互，不支持后台任务、任务 ID 和伪终端。
- 普通 `run` 实时透传两个字节流，正常结束即返回子进程原始退出码。对接 PowerShell 的项目脚本宜明确输出 UTF-8，避免中文乱码。其他命令默认面向人显示，加全局 `--json` 后只输出一个 UTF-8 结果。`run` 搭配 `--json` 时改为按行输出带 `stream`、`seq`、`data_base64` 的事件和最后一条终态。`mcp` 不使用该选项。
- 管理命令成功或空列表返回 0，配置或参数问题 2，未连接或未认证 3，会话或同步问题 4，执行基础设施错误 5，超时 124，主动取消 130，结果未知 125。子进程也可能返回相同数字，自动化用末条事件的 `kind` 判别 `exit` 与 `error`。命令行语法解析错误由 clap 直接报告在 stderr，可能没有 JSON 事件。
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

项目工具都需要 `project_root: string`，值为台式机绝对目录。无活动项目时仅允许设备状态、项目状态、服务注册清单、只读同步预览、开始与幂等停止。下表省略共同字段。标有 `?` 的参数可选。计数和偏移使用非负整数，时限和页大小必须大于零。列表类工具接受 `cursor?: string`、`limit?: integer`，返回 `items`、`next_cursor`，默认 100 项、最多 500 项，末页游标为空。

| 工具 | 其他输入 | 返回与副作用 |
| --- | --- | --- |
| `begin_test` | 无 | 初始化或复用，返回与 `start` 相同的项目状态 |
| `end_test` | 无 | 停止整个项目并返回清理结果，适用于同步受阻状态 |
| `get_status` | `project_root` 可省略，`device?: string` | 在线、版本、资源、项目与同步状态。查询不刷新空闲计时 |
| `sync` | `dry_run?: boolean` | 实际同步或无写入预览，与 CLI 共用计划 |
| `run` | `program: string`、`args: string[]`、`timeout_s?: integer`、`map_paths?: boolean` | 与 CLI 同一执行器。完成时返回 `exit_code`、`stdout`、`stderr`、`duration_ms` 和截断标记 |
| `list_servers` | 可省略项目根查询设备注册表 | 注册名、传输方式、作用域、状态、最近错误。不启动服务，不返回凭据 |
| `list_tools` | `server: string` | 按需连接，返回工具名与说明 |
| `describe_tool` | `server: string`、`tool: string` | 返回原工具输入 Schema、可用的输出 Schema、说明与注解 |
| `call_tool` | `server: string`、`tool: string`、`arguments: object` | 等待同步并校验参数，调用指定工具，返回下游 MCP 结果 |
| `read_file` | `path: string`、`start_line?: integer`、`line_count?: integer`、`encoding?: string` | 文本与实际行范围，行号从 1 开始，附下一行及截断标记 |
| `read_image` | `path: string` | 以 MCP 图片内容返回实际格式与字节，不把图片当纯文本 |
| `list_directory` | `path: string` | 目录项、类型、大小和修改时间 |
| `search_files` | `path: string`、`glob: string` | 符合条件的远程路径列表 |
| `search_content` | `path: string`、`text: string`、`glob?: string`、`encoding?: string` | 按字面值查找，返回文件、行号与匹配片段 |
| `file_info` | `path: string` | 类型、大小、修改时间、链接标志 |
| `capture_screen` | `display_id?: string` | 指定显示器或主屏幕的图片、分辨率和采集时间 |
| `list_windows` | 无 | 当前登录用户桌面的可见顶层窗口、窗口标识、标题、PID |
| `get_window_info` | `window_id: string` | 标题、PID、进程名、位置、尺寸、最小化和响应状态 |
| `capture_window` | `window_id: string` | 指定窗口图片或明确的捕获失败原因 |

`run`、`call_tool` 以及需要首次启动项目级服务的工具发现操作必须先等待同步。已缓存的只读描述、远程文件读取、系统状态与观察工具不经同步，便于排查阻塞。配对、撤销、更新由 CLI 或 Node 设置操作，不隐式挂在测试开始阶段。

### 结果和限制

1. **MCP 保真**。先尝试保留工具的 `content`、`structuredContent`、`isError`、`_meta` 和图片 MIME 类型。外层 `call_tool` 不声明与各下游输出冲突的固定输出 Schema。接入层元数据使用独立命名空间，不改下游正文。不能保真的内容明确报不兼容，不静默丢弃图片或伪造成功。
2. **失败分层**。协议格式错误按 MCP 协议返回。DevRelay 同步或执行故障用 `isError=true` 和统一错误对象。下游工具业务失败按原结果透传。`run` 的非零退出码保留在结果内，标为工具执行失败并与网络中断区分。工具发来 `pending`、`partial` 或弹窗信息仍需按下游语义处理。
3. **输出大小**。MCP 命令默认各保留最后 256 KiB，标明截断、接收字节数和编码错误，完整长日志建议由项目落在镜像外，再用 `search_content` 和 `read_file` 定位。文件单次文本上限 256 KiB，图片原始字节上限 8 MiB。留意 `next_line` 和 `truncated`。聚合结果另有 32 MiB 限制，Magpie 与上游客户端可能另设上限。
4. **文件与窗口**。诊断路径支持远程绝对路径、相对工作目录的路径及显式标为本地来源的 `path_origin="local"`，默认远程，避免意外二次映射。递归搜索跳过链接。窗口标识绑定本次登录桌面和进程身份，复用或过期时报错。只在用户允许的范围内观察，默认优先游戏工具，现有 Computer Use 授权约定仍然有效，不持续采集、抢焦点、操作输入或写入剪贴板。
5. **系统状态**。按需返回设备名、地址、往返延迟、CPU、内存、各 GPU 利用率、显存、项目盘剩余空间、电源及活动项目数。单位为毫秒、字节和百分比，附采样时间。驱动不支持则返回空值和原因，不以零代替。无历史采样服务。

### 下游服务生命周期

按 [MCP 初始化与能力协商](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)、[传输规范](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 和 [工具规范](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) 实现。参考基线为 2025-11-25，实际版本与双方协商。以工具调用为第一版边界，不承诺任意下游提示词、资源订阅或客户端采样能力。

- `list_servers` 只枚举注册与连接状态。第一次需要工具时启动或连接，初始化成功后枚举清单，处理分页、变更通知与缓存失效。连接失败先尝试一次重新连接。调用可能已经产生副作用时只恢复连接，不重复投递。
- stdio 服务的工作目录由项目决定，连接键包含项目和会话代次。stdout 专供协议，stderr 用于诊断。HTTP 使用 Node 本地配置，支持 Streamable HTTP，旧版 HTTP+SSE 用独立适配并单独验证。`scope="device"` 表示该地址指向共享端点，0.1.0 仍按项目持有客户端连接和状态。
- 项目停止时释放其连接引用。只回收 Node 创建且归该项目所有的桥接进程，不按进程名批量终止游戏、其他项目或已有编辑器。下游取消按能力转发，无法证明操作已停止时保留未知状态。

## 3. DevRelay Skill 的执行约定

仅在明确要求使用笔记本时进入本流程。普通开发、Git 和未指定设备的后续测试保持本地。Skill 在后续阶段编写，本次不安装、不修改任何现有 Skill。

1. 确认项目根和目标设备，检查 `get_status`。首次使用新映射先查看 `sync(dry_run=true)` 的删除范围。显式开启后记录是否复用。另一 Agent 已开的共享会话不应被借用者擅自结束。
2. 终端操作走 `devrelay run` 或 MCP `run`，游戏操作走 `list_servers → list_tools → describe_tool → call_tool`。服务连接失败先重连，始终禁止本机回退。远程命令只同步执行。
3. 每次修改后由 DevRelay 确保文件就绪。游戏内是否热更新由原有 Skill 和项目规则判断。若有疑问，核对已加载模块版本、资源效果或本轮日志。不能把磁盘摘要当游戏内状态。
4. 按业务入口完成验证，保留异常、复现步骤、目标实例和版本证据。结束本次创建的会话，即使测试失败也要尝试收尾。借用者仅释放自己的工作，项目所有权由调用方约定，不增加会话 ID 或引用计数接口。

### MC 验收路径

开始前确认笔记本当前 `.mcdev.json` 中的目标世界、`reset_world`、模组目录、游戏路径和 MCP 开关。若 `before_test` 会启动游戏，项目脚本须在启动前完成核验。配置不明或有误重置风险时先停止。按原 Skill 使用后台启动参数避免抢鼠标，MCDK 桥和启动命令使用同一远程工作目录。

先取错误日志基线，再调用项目已有测试入口。例中表达式仅用于连通性检查，不能判定业务通过。

```json
{
  "project_root": "E:/MCMod/Mod/MyProject/ADanceOfRedAndBlue",
  "server": "mcdk",
  "tool": "execute_code",
  "arguments": {"code": "1 + 1", "is_client": true, "direct_return": true}
}
```

区分客户端和服务端，优先看结构化返回。失败或异常时再补日志。检查自动热更，必要时重载资源。JSON UI 优先用调试器，视觉效果才截图，性能报告用远程文件工具读取。游戏输入只在明确需要并获授权时按原 Skill 操作。桌面版通过不代表手机端通过。

### UGC 验收路径

核对编辑器当前工程。按 `ue_skill` 与项目约定进行实机验证。简单静态检查不自动启用 PIE。无限基因法则通常用子模式 1002，具体以项目规则为准，DevRelay 不硬编码此值。

```json
{
  "project_root": "E:/GPUGC/the_law_of_infinite_genes",
  "server": "ugcaskq",
  "tool": "ue_pie",
  "arguments": {"action": "status"}
}
```

先处理 `alert` 和 `next`。保留会话、DS、玩家标识和各自日志路径。只使用工具实际返回的玩家标识。Lua 修改后按能否热更选择重载或重启 PIE。分别核对 DS 权威状态和客户端表现，用 `search_content` 在对应日志中查 `[LuaException]`。调用已发送不等于断言通过。按需验证多人或弱网操作，测试完恢复改动并关闭本次 PIE。涉及编辑器写入时先判断目标是否属于可覆盖镜像，不默认保存或回传资源。
