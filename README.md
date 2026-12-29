# DevRelay

台式机保留 Agent、编辑器和 Git。只有明确要求“用笔记本测试”时才启动远程会话。笔记本执行测试，台式机同步收到输出和结果。结束后停止监听，普通本机命令和 MCP 保持原样。

**Windows x64 · v0.2.0**　控制端和执行端各一个 EXE。新版增加同步索引、会话耗时统计、只读核验、增量日志、批量读取、CLI 下游调用、同步等待和条件停止。版本间的测试范围与耗时见[联测记录](docs/联测记录.md)。

## 1. 两端各放一个程序

- **笔记本**　把 `DevRelayNode.exe` 放在当前用户可写、独立于游戏和同步目录的固定文件夹，运行后在通知区域打开设置。建议在已登录的普通用户桌面启动。需要用到的 pwsh、MCDK、MCDK 桥、编辑器和插件由笔记本提供。这里无需 Magpie、Rust 或第二个 Agent。
- **台式机**　将 `DevRelay.exe` 放在固定目录。需要推送升级时，再把新版 `DevRelayNode.exe` 放到同一目录。控制端无托盘，首次请求按需启动后台，停止项目后空闲约 5 分钟退出。
- **家用网络**　默认监听 TCP 43170。仅在可信专用网络放行笔记本的执行端程序，入站来源尽量限于台式机 IP。不要对公网转发端口。发现失败可以手填地址。游戏 MCP 继续监听笔记本本机。SSH 只用于本次部署测试，日常通信不依赖 SSH。

配对意味着台式机能以笔记本当前用户权限执行命令、读取文件和推送程序。请只配对自己的设备，先检查项目 TOML 与钩子。`sync = true` 允许覆盖和删除目标目录内的文件，**不要指向游戏安装、唯一工程、真实存档或 DevRelay 安装目录**。

## 2. 首次配对

笔记本托盘选择“开始配对”，查看指纹和一次性码。台式机在控制端所在目录打开 PowerShell 7，先运行前两行。将示例地址换成发现列表中对应笔记本的真实地址，再执行配对。根据提示输入**笔记本上显示的**指纹和配对码。一次性码有效 120 秒，最多尝试 5 次。

```powershell
$dr = (Resolve-Path .\DevRelay.exe).Path
& $dr discover
& $dr pair 192.168.1.25:43170 --name legion
& $dr devices
& $dr --device legion status
```

若 `discover` 为空，取笔记本 WLAN 的 IPv4 地址，加上设置中的端口。`0.0.0.0` 是监听范围，不用作连接目标。指纹不一致时停止配对，核实设备。测试用的临时身份不能用于个人安装。

## 3. 做一次无游戏的最小测试

台式机选一个含 `src` 的测试项目，在根目录新建 `devrelay.toml`。把示例工作目录换成笔记本上可写、允许覆盖的独立测试目录。没有需要同步的文件时可省略整个 `[[mapping]]` 段。

```toml
version = 1
device = "legion"

[test]
remote_workdir = "C:/DevRelayWork/Sample"

[[mapping]]
name = "scripts"
local = "src"
remote = "src"
sync = true
exclude = ["cache/", "*.log"]
```

`local` 相对台式机项目根，`remote` 相对笔记本工作目录。这里会使笔记本 `C:\DevRelayWork\Sample\src` 的受管内容与台式机 `src` 一致，包括删除目标独有文件。源目录存在且为空时也会清空受管内容。`sync = false` 只换算路径，不复制文件。全局安装路径、MC 和 UGC 示例见[配置与同步](docs/配置与同步.md)。

在同一个 PowerShell 窗口切到台式机项目根，先单独执行预览并检查删除清单。

```powershell
& $dr --json sync --dry-run
```

确认范围正确后再执行。测试会话可被 CLI 与 MCP 复用，下例只关闭自己创建的会话。

```powershell
$session = & $dr --json start | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $session.state -ne 'ready') { throw ($session | ConvertTo-Json -Depth 8) }
try {
    & $dr run hostname
    if ($LASTEXITCODE) { throw '设备名查询失败' }
    & $dr run --timeout 30 pwsh -NoProfile -NonInteractive -Command Get-Location
    if ($LASTEXITCODE) { throw '工作目录查询失败' }
    & $dr sync
    if ($LASTEXITCODE) { throw '同步失败' }
    & $dr verify --mapping scripts
    if ($LASTEXITCODE) { throw '目录核验未通过' }
    & $dr stats
} finally {
    if (!$session.reused) { & $dr stop --if-epoch $session.epoch --if-idle }
}
```

项目初始化完成后自动同步。需要中途取消准备脚本时，可以从另一个终端对同一项目执行 `devrelay stop`。保存后可以立即 `run` 或调用下游 MCP，DevRelay 会先重新核对两端。同步失败时返回阶段和原因并阻止本次测试。已确认落盘不代表游戏已热更新。每条命令均同步等待，CLI 实时转发标准输出、错误和退出码。没有后台任务收件箱。

`DevRelay.exe` 在台式机 PATH 中时，可直接用 `devrelay run mcdk games` 检查笔记本上的 MCDK。先开始会话，并让 `mcdk.exe` 位于笔记本执行端可见的 PATH，或使用绝对路径。**不要用无参数 `mcdk` 探测安装**，启动前检查工作目录中的 `.mcdev.json`、专用测试世界和 `reset_world`。

## 4. 让 Agent 通过一个 MCP 使用笔记本

1. 笔记本托盘设置里按[配置示例](docs/配置与同步.md)添加 `[[mcp]]`。MC 使用笔记本桥程序的绝对路径，工作目录由项目决定。UGC 使用笔记本编辑器插件实际提供的本机 URL。保存后检查连接。
2. 台式机在 Magpie 增加一个名为 `devrelay` 的 stdio 服务。命令为 `DevRelay.exe` 绝对路径，唯一参数是 `mcp`。使用支持本地库配置的 Magpie 时，也可以在上面的 PowerShell 窗口执行 `magpie library mcp add devrelay $dr mcp agents=codex --local`。按当前路由设置刷新工具。保留已有本机游戏服务。
3. 需要 Agent 自动遵循流程时，将源码仓库中的 `skills/devrelay-testing` 目录作为本地 Skill 导入台式机的技能库。安装前检查同名项，避免覆盖个人配置。详见 [Skill 原文](skills/devrelay-testing/SKILL.md)。
4. 在台式机项目上下文说“用笔记本测试这个项目”。调用顺序为 `get_status → sync(dry_run) → begin_test → list_servers → list_tools → describe_tool → call_tool → end_test`。项目工具传台式机绝对 `project_root`。所有远程终端指令从 `devrelay run` 或对应 MCP `run` 进入。一次调用失败不会自动改在台式机运行。

### 单次收发项目文件

会话就绪后，用 `devrelay upload .tmp/tracks.npz` 发送临时输入，用 `devrelay download .tmp/result.json` 取回测试结果。省略目标时写入接收端项目的 `.tmp`，保留源文件名。MCP 对应 `upload_file` 和 `download_file`。两端均需支持单文件传输。详见[参数与覆盖规则](docs/CLI与MCP接口.md#单次收发项目文件)。

### 录制测试窗口

在已就绪的项目中，先确认用户授权录制的目标。用 `& $dr observe list_windows` 查询窗口标识，按需启动录制。下面的命令在 30 秒后自动停止，也可以在复现问题后提前停止。

```powershell
$clip = & $dr --json record start --window-id '替换为窗口标识' --duration-s 30 | ConvertFrom-Json
if ($LASTEXITCODE) { throw '录屏启动失败' }
# 在这里复现问题
& $dr record status
$video = & $dr --json record stop --recording-id $clip.recording_id | ConvertFrom-Json
if ($video.state -eq 'stopped') { & $dr download $video.remote_path }
```

录屏使用 `windows-capture` 生成无声 H.264 MP4。下载后文件位于台式机项目的 `.tmp`。显示器选择、帧率及 MCP 调用见[录屏接口](docs/CLI与MCP接口.md#录屏与下载)。

### 在终端复查一次测试

在已开始的项目中，可以从 CLI 查询与 MCP 相同的下游工具。先用 `tools servers` 查看实际服务名，再以返回的 Schema 为准构造参数。示例中的服务名和日志路径需要按项目调整。

```powershell
& $dr tools servers
& $dr tools list ugcaskq
& $dr observe tail_file --args '{"path":"Logs/client.log","line_count":30}'
& $dr --json stats | ConvertFrom-Json | Select-Object -ExpandProperty recent
```

`tools call` 默认只调用一次。指定 `--wait` 后，仅当下游明确给出同一工具的下一次等待参数时继续，遇到弹窗阻塞或未知结果就返回。日志可用 `read_changes` 取得游标，再用 `wait_for_content` 只等新行。批量文件查询用 `batch_read`。具体参数和[示例见接口文档](docs/CLI与MCP接口.md)。

`verify` 会完整核对受管文件，支持附加检查编辑器目录联接，不会主动同步。核验报告与 `stats` 分别用于检查文件一致性和定位慢调用。条件停止遇到 `BUSY` 会保留现场，等在途调用完成后可带同一代次重试。

## 5. 排错、升级和移除

| 现象 | 处理 |
| --- | --- |
| 连接失败 | 检查笔记本是否休眠、执行端是否正在运行、地址端口及专用网络规则。查看 `devices`、`--device legion status` 和两端的 `operations.log` |
| `NO_ACTIVE_TEST` / `SYNC_BLOCKED` | 核对项目根并开始会话。排查具体路径、文件锁、失联磁盘和目录联接，修好后手动 `sync`。配置改变后先停止旧会话，再重新预览和启动 |
| `OUTCOME_UNKNOWN` / `CLEANUP_FAILED` | 检查远端日志和实际副作用。未判明结果前避免重复执行。清理脚本发生变化时核实残留进程，手动完成必要的收尾 |
| `DESKTOP_UNAVAILABLE` | 在笔记本已登录的交互式桌面运行执行端。SSH 会话不能代替用户桌面。桌面诊断需要另行授权 |

台式机状态在 `%LOCALAPPDATA%\DevRelay`，笔记本在 `%LOCALAPPDATA%\DevRelayNode`。可分别用绝对路径环境变量 `DEVRELAY_HOME` 和 `DEVRELAY_NODE_HOME` 隔离。不要共享或提交身份、配对记录和日志。项目配置丢失时用 `& $dr --project 'E:\原项目根' stop` 结束原会话。

- **升级**　先停止所有远程测试，等旧控制后台空闲退出，替换台式机上的两个 EXE 并重启 Magpie 中的 DevRelay 服务以刷新工具列表。在台式机执行 `& $dr --device legion update-node`，默认推送控制端同目录的 `DevRelayNode.exe`。也可以用 `--package 'E:\新版\DevRelayNode.exe'` 指定文件。程序相同会跳过。用 `status` 核对版本、指纹和 `last_update`。程序未签名，请只使用可信来源的 EXE。旧版 `DevRelayNode.json` 如仍在同目录，必须与 EXE 匹配。
- **恢复**　若台式机断线，先让笔记本完成本地健康检查，再查询状态。若启用失败，更新程序尝试回滚。必要时先退出执行端，备份原安装和状态目录，核对安装目录 `.devrelay-update-<id>\plan.json` 的旧版本摘要，将对应 `previous.exe` 复制回原目录并命名为 `DevRelayNode.exe`。重启后检查状态，保留 `update.pending` 供恢复流程处理。
- **移除**　先结束会话，执行 `& $dr unpair legion`，确认 `remote_revoked=true`。笔记本离线时需在托盘手动撤销。取消登录自启，退出执行端，移除自己添加的防火墙规则、Magpie 条目、Skill 和程序。两端状态目录含身份信息，确认不再需要后分别处理，避免删除游戏和工程数据。

## 6. 从源码构建

使用 Windows x64、Rust 2024 的 MSVC 工具链、Visual Studio C++ 构建工具、Windows SDK 和 CMake。Protobuf 编译器由构建依赖提供。

在台式机运行项目根目录的 `release.cmd`，脚本会将 `DevRelay.exe` 和 `DevRelayNode.exe` 发布到 `release` 目录，然后自动执行 `.\release\DevRelay.exe --device legion update-node` 并等待结果。发布前请先配对名为 `legion` 的设备，确保执行端在线且已结束测试。更新失败时，脚本保留两个 EXE 并返回更新命令的退出码。

如只需本地构建和回环测试，可在项目根目录用 PowerShell 7.4 或更高版本运行以下命令。这组命令不会连接笔记本。

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo +nightly fmt --all --check
cargo build --workspace --bins --release --locked --target-dir build
pwsh -NoProfile -File tests/Smoke.ps1 -Build release
```

回环测试使用随机端口、独立的两端状态、临时项目和一个测试 MCP，结束后会自行清理。架构与接口见[技术架构](docs/技术架构.md)和[CLI 与 MCP 接口](docs/CLI与MCP接口.md)。
