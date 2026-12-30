#Requires -Version 7.4
param(
    [ValidateSet('debug', 'release')]
    [string]$Build = 'debug',
    [ValidateNotNullOrEmpty()]
    [string]$FixtureWindowId
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$root = Split-Path -Parent $PSScriptRoot
$parent = [IO.Path]::GetFullPath((Join-Path $root '.tmp'))
$lab = Join-Path $parent ('smoke-' + [guid]::NewGuid().ToString('N'))
$project = Join-Path $lab '项目 A'
$work = Join-Path $lab 'work'
$cli = Join-Path $lab 'DevRelay.exe'
$exe = Join-Path $lab 'DevRelayNode.exe'
$oldHome = $env:DEVRELAY_HOME
$oldTemp = $env:TEMP
$oldTmp = $env:TMP
$node = $null
$mcp = $null

function Assert-RelaySmoke([bool]$Condition, [string]$Check) {
    if (!$Condition) { throw "失败  $Check" }
    Write-Host "通过  $Check"
}

function Invoke-RelaySmokeRpc([string]$Method, [hashtable]$Params, [switch]$Defer) {
    $request = @{ jsonrpc = '2.0'; method = $Method; params = $Params }
    if ($Method -ne 'notifications/initialized') { $request.id = [guid]::NewGuid().ToString('N') }
    $mcp.StandardInput.WriteLine(($request | ConvertTo-Json -Compress -Depth 16))
    if (!$request.id) { return }
    if ($Defer) { return $request.id }
    Receive-RelaySmokeRpc $request.id
}

function Receive-RelaySmokeRpc([string]$RequestId) {
    $line = $mcp.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(20)).GetAwaiter().GetResult()
    $response = $line | ConvertFrom-Json -Depth 32
    if ($response.id -cne $RequestId -or $response.error) { throw "MCP 调用失败 $line" }
    $response.result
}

function Invoke-RelaySmoke {
    $result = & $cli --json --project $project @args
    if ($LASTEXITCODE) { throw ($result -join [Environment]::NewLine) }
    $result | ConvertFrom-Json -Depth 100
}

try {
    [IO.Directory]::CreateDirectory("$project\src\ui") | Out-Null
    $env:TEMP = $env:TMP = $lab
    $env:DEVRELAY_HOME = Join-Path $lab 'controller'
    Copy-Item -LiteralPath "$root\build\$Build\DevRelay.exe" -Destination $cli
    Copy-Item -LiteralPath "$root\build\$Build\DevRelayNode.exe" -Destination $exe
    $info = [Diagnostics.ProcessStartInfo]::new($exe, '--console --pair --no-discovery --bind 127.0.0.1:0')
    $info.WorkingDirectory = $lab
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Environment['DEVRELAY_NODE_HOME'] = Join-Path $lab 'node'
    $info.Environment['DEVRELAY_SMOKE_WORK'] = $work
    [IO.Directory]::CreateDirectory("$lab\node") | Out-Null
    $pwsh = Join-Path $PSHOME 'pwsh.exe'
    $mock = Join-Path $PSScriptRoot 'Mock-Bridge.ps1'
    Set-Content -LiteralPath "$lab\node\config.toml" -Value @"
version = 1
[[mcp]]
name = "fixture"
transport = "stdio"
command = $(ConvertTo-Json -InputObject $pwsh -Compress)
args = ["-NoProfile", "-NonInteractive", "-File", $(ConvertTo-Json -InputObject $mock -Compress)]
scope = "project"
"@
    $node = [Diagnostics.Process]::Start($info)
    $banner = $node.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(12)).GetAwaiter().GetResult()
    if ($banner -notmatch '^DevRelayNode \S+ (127\.0\.0\.1:\d+) ([0-9A-Fa-f]{64})$') {
        throw '无法启动回环执行端'
    }
    $address = $Matches[1]
    $fingerprint = $Matches[2]
    $pair = $node.StandardOutput.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(5)).GetAwaiter().GetResult()
    if ($pair -notmatch '^PAIR \d{8}$') { throw '未收到配对信息' }
    $device = $pair.Substring(5) | & $cli --json pair $address --name smoke --fingerprint $fingerprint |
        ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 0 -and $device.fingerprint -ceq $fingerprint) '指纹配对'
    $update = Invoke-RelaySmoke update-node
    Assert-RelaySmoke ($update.state -eq 'unchanged' -and $update.sha256 -eq (Get-FileHash -LiteralPath $exe).Hash) '仅用两个 EXE 核对升级'
    Set-Content -LiteralPath "$lab\DevRelayNode.json" -Value '{}'
    $invalid = & $cli --json update-node --package $exe | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -ne 0 -and $invalid.error.code -eq 'INVALID_PACKAGE') '拒绝损坏的旧版清单'
    Remove-Item -LiteralPath "$lab\DevRelayNode.json"
    $staleUpdate = "$lab\.devrelay-update-0e22a61d38554f548fb76a70f5ec3149"
    [IO.Directory]::CreateDirectory($staleUpdate) | Out-Null
    Set-Content -LiteralPath "$staleUpdate\plan.json" -Value '{}'
    Copy-Item -LiteralPath $exe -Destination "$staleUpdate\previous.exe"
    [IO.Directory]::CreateDirectory("$lab\pkg") | Out-Null
    $candidateExe = "$lab\pkg\DevRelayNode.exe"
    [IO.File]::WriteAllBytes($candidateExe, ([IO.File]::ReadAllBytes($exe) + [byte[]]@(0, 0, 0, 0)))
    $candidateHash = (Get-FileHash -LiteralPath $candidateExe).Hash
    $upgraded = & $cli --json update-node --package $candidateExe | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 0 -and $upgraded.state -eq 'succeeded' -and
        (Get-FileHash -LiteralPath $exe).Hash -eq $candidateHash -and
        @(Get-ChildItem -LiteralPath $lab -Force -Filter '.devrelay-update-*').Count -eq 0) '推送更新后自动清理临时目录'
    Assert-RelaySmoke ($node.WaitForExit(5000)) '旧执行端进程在更新后退出'
    $node.Dispose()
    $node = @(Get-Process -Name DevRelayNode -ErrorAction SilentlyContinue | Where-Object Path -EQ $exe)[0]
    Assert-RelaySmoke ($null -ne $node -and !$node.HasExited) '新执行端进程接管服务'
    $config = @"
version = 1
device = "smoke"
[test]
remote_workdir = $(ConvertTo-Json -InputObject $work -Compress)
[[mapping]]
name = "scripts"
local = "src"
remote = "src"
sync = true
exclude = ["cache/"]
"@
    Set-Content -LiteralPath "$project\devrelay.toml" -Value $config
    $source = Join-Path $project 'src\main.lua'
    [IO.File]::WriteAllText($source, 'first')
    $preview = Invoke-RelaySmoke sync --dry-run
    Assert-RelaySmoke ($preview.files -eq 1 -and $preview.dry_run -and !(Test-Path -LiteralPath $work)) '预览无写入'

    [IO.Directory]::CreateDirectory("$work\src\cache") | Out-Null
    Set-Content -LiteralPath "$work\src\cache\keep" -Value 'keep'
    Set-Content -LiteralPath "$work\src\extra" -Value 'old'
    $session = Invoke-RelaySmoke start
    Assert-RelaySmoke ($session.state -eq 'ready' -and $session.sync.deletions -eq 1 -and
        !(Test-Path -LiteralPath "$work\src\extra") -and (Test-Path -LiteralPath "$work\src\cache\keep")) '整目录覆盖与排除项'
    $again = & $cli --json --project $project.ToUpperInvariant() start | ConvertFrom-Json
    Assert-RelaySmoke ($again.reused -and $again.epoch -eq $session.epoch -and (Invoke-RelaySmoke sync).bytes -eq 0) '复用与零字节增量'
    $check = Invoke-RelaySmoke verify --mapping scripts --path "$work\src"
    Assert-RelaySmoke ($check.ok -and $check.path_check.matches -and $check.totals.local_files -eq 1 -and
        $check.totals.matched -eq 1) '完整校验同步目录'
    New-Item -ItemType Junction -Path "$lab\editor" -Target "$work\src\ui" | Out-Null
    $check = Invoke-RelaySmoke verify --mapping scripts --path "$lab\editor" --relative ui
    Assert-RelaySmoke ($check.path_check.matches) '校验编辑器目录联接与映射子目录'
    $excluded = & $cli --json --project $project verify --mapping scripts --path "$work\src\cache" --relative cache | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 2 -and $excluded.error.code -eq 'INVALID_ARGUMENT') '拒绝核验被排除的子目录'
    $wrong = & $cli --json --project $project verify --mapping scripts --path "$lab\editor" | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 1 -and !$wrong.ok -and !$wrong.path_check.matches) '识别编辑器目录不符'

    Set-Content -LiteralPath "$project\devrelay.toml" -Value $config.Replace('"smoke"', '"other"')
    Assert-RelaySmoke ((Invoke-RelaySmoke start).epoch -eq $session.epoch -and
        (Invoke-RelaySmoke sync --dry-run).bytes -eq 0) '更改配置后继续复用原会话和预览范围'
    Remove-Item -LiteralPath "$project\devrelay.toml"
    [IO.File]::WriteAllText($source, 'other')
    $out = & $cli --project $project run pwsh -NoProfile -NonInteractive -Command 'Get-Content .\src\main.lua; exit 37'
    Assert-RelaySmoke ($LASTEXITCODE -eq 37 -and $out -ceq 'other') '保存后立即读取与原始退出码'
    $client = [Diagnostics.ProcessStartInfo]::new($cli, 'mcp')
    $client.UseShellExecute = $false
    $client.CreateNoWindow = $true
    $client.RedirectStandardInput = $client.RedirectStandardOutput = $true
    $client.StandardInputEncoding = $client.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $mcp = [Diagnostics.Process]::Start($client)
    $null = Invoke-RelaySmokeRpc initialize @{
        protocolVersion = '2025-11-25'
        capabilities = @{}
        clientInfo = @{ name = 'smoke'; version = '1.0.0' }
    }
    Invoke-RelaySmokeRpc 'notifications/initialized' @{}
    $tools = (Invoke-RelaySmokeRpc 'tools/list' @{}).tools.name
    Assert-RelaySmoke ($tools.Count -eq 30 -and $tools -contains 'upload_file' -and $tools -contains 'download_file' -and
        $tools -contains 'call_tool' -and $tools -contains 'start_recording' -and $tools -contains 'stop_recording' -and
        $tools -contains 'recording_status') 'MCP 入口与工具清单'
    $begin = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'begin_test'; arguments = @{ project_root = $project } }
    Assert-RelaySmoke ($begin.structuredContent.reused -and $begin.structuredContent.epoch -eq $session.epoch) 'MCP 复用 CLI 会话'
    $recording = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'recording_status'; arguments = @{ project_root = $project } }
    Assert-RelaySmoke ($recording.structuredContent.state -eq 'idle' -and
        (Invoke-RelaySmoke record status).state -eq 'idle') 'CLI 和 MCP 查询初始录屏状态'
    foreach ($attempt in 1..2) {
        $capture = Invoke-RelaySmokeRpc 'tools/call' @{
            name = 'capture_window'; arguments = @{ project_root = $project; window_id = 'invalid-window' }
        }
        $fault = $capture.structuredContent.error
        Assert-RelaySmoke ($capture.isError -and $fault.code -eq 'DESKTOP_UNAVAILABLE' -and !$node.HasExited) "无效窗口仅使本次截图失败 $attempt"
    }
    Assert-RelaySmoke ((Invoke-RelaySmoke status).project.epoch -eq $session.epoch) '截图失败后保留原会话'
    if ($FixtureWindowId) {
        foreach ($attempt in 1..2) {
            # 连拍无法覆盖捕获结束一段时间后系统卸载 WinRT 实现的情况。
            if ($attempt -eq 2) { Start-Sleep -Seconds 60 }
            $capture = Invoke-RelaySmokeRpc 'tools/call' @{
                name = 'capture_window'; arguments = @{ project_root = $project; window_id = $FixtureWindowId }
            }
            Assert-RelaySmoke (!$capture.isError -and !$node.HasExited -and
                $capture.structuredContent.window_id -ceq $FixtureWindowId -and
                $capture.content[0].mimeType -eq 'image/png' -and $capture.content[0].data.Length -gt 0
            ) "间隔一分钟捕获临时窗口 $attempt"
        }
        Assert-RelaySmoke ((Invoke-RelaySmoke status).project.epoch -eq $session.epoch) '间隔截图后原会话仍可用'
    }
    $blob = [byte[]]::new(3MB + 7)
    [Random]::new(42).NextBytes($blob)
    [IO.File]::WriteAllBytes("$project\动画.bin", $blob)
    [IO.File]::WriteAllText("$work\src\main.lua", 'keep')
    $up = Invoke-RelaySmoke upload '动画.bin'
    $hash = (Get-FileHash -LiteralPath "$project\动画.bin").Hash
    Assert-RelaySmoke ($up.success -and $up.verified -and !$up.skipped -and $up.bytes -eq $blob.Length -and
        $up.remote_path -eq "$work\.tmp\动画.bin" -and (Get-FileHash -LiteralPath $up.remote_path).Hash -eq $hash) '多帧二进制上传与默认路径'
    $repeat = Invoke-RelaySmokeRpc 'tools/call' @{
        name = 'upload_file'; arguments = @{ project_root = $project; local_path = "$project\动画.bin" }
    }
    Assert-RelaySmoke ($repeat.structuredContent.skipped -and $repeat.structuredContent.blake3 -eq $up.blake3) 'MCP 同内容跳过'
    $down = Invoke-RelaySmokeRpc 'tools/call' @{
        name = 'download_file'; arguments = @{ project_root = $project; remote_path = $up.remote_path }
    }
    Assert-RelaySmoke ($down.structuredContent.verified -and $down.structuredContent.local_path -eq "$project\.tmp\动画.bin" -and
        (Get-FileHash -LiteralPath "$project\.tmp\动画.bin").Hash -eq $hash) 'MCP 下载并回读校验'
    [IO.File]::WriteAllBytes("$project\empty", [byte[]]::new(0))
    $conflict = & $cli --json --project $project upload empty '.tmp/动画.bin' | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 5 -and $conflict.error.code -eq 'ALREADY_EXISTS' -and
        (Get-FileHash -LiteralPath $up.remote_path).Hash -eq $hash) '不同内容默认拒绝覆盖'
    $empty = Invoke-RelaySmoke upload empty '.tmp/动画.bin' --overwrite
    $received = Invoke-RelaySmoke download '.tmp/动画.bin' "$project\.tmp\动画.bin" --overwrite
    Assert-RelaySmoke ($empty.verified -and $received.verified -and (Get-Item -LiteralPath $received.local_path).Length -eq 0) '显式覆盖与空文件'
    foreach ($attempt in @(
        @('upload','empty','SRC/other'), @('download','.tmp/动画.bin','src/other'),
        @('upload','empty','../outside'), @('download','.tmp/动画.bin',"$lab\outside"),
        @('upload','empty','x:stream'), @('download','../outside','out')
    )) {
        $denied = & $cli --json --project $project @attempt --overwrite | ConvertFrom-Json
        Assert-RelaySmoke ($LASTEXITCODE -eq 2 -and $denied.error.code -eq 'INVALID_ARGUMENT') "拒绝写同步目录或越界 $attempt"
    }
    New-Item -ItemType Junction -Path "$work\shortcut" -Target $project | Out-Null
    $denied = & $cli --json --project $project upload empty 'shortcut/leak' | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -ne 0 -and !(Test-Path -LiteralPath "$project\leak")) '拒绝穿过目录联接'
    Assert-RelaySmoke ([IO.File]::ReadAllText("$work\src\main.lua") -ceq 'keep') '传输不触发目录镜像'
    [IO.File]::WriteAllText("$work\src\main.lua", 'other')
    $probe = @{ project_root = $project; server = 'fixture'; tool = 'probe' }
    $schema = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'describe_tool'; arguments = $probe }
    Assert-RelaySmoke ($schema.structuredContent.inputSchema.required -contains 'message') '下游 Schema'
    $probe.arguments = @{ message = '本轮调用' }
    $call = @{ name = 'call_tool'; arguments = $probe }
    [IO.File]::WriteAllText($source, 'third')
    $result = Invoke-RelaySmokeRpc 'tools/call' $call
    Assert-RelaySmoke (!$result.isError -and $result.content[0].text -ceq '本轮调用' -and
        $result.structuredContent.cwd -eq $work -and $result.structuredContent.source -ceq 'third') '工具调用前同步与结果透传'

    $stale = Invoke-RelaySmokeRpc 'tools/call' @{
        name = 'end_test'; arguments = @{ project_root = $project; if_epoch = 'stale'; if_idle = $true }
    }
    Assert-RelaySmoke ($stale.isError -and $stale.structuredContent.error.code -eq 'STALE_SESSION') '拒绝结束其他代次'
    $target = "$work\src\main.lua"
    $stamp = [IO.File]::GetLastWriteTimeUtc($target)
    [IO.File]::WriteAllText($target, 'stale')
    [IO.File]::SetLastWriteTimeUtc($target, $stamp)
    $check = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'verify'; arguments = @{ project_root = $project } }
    Assert-RelaySmoke (!$check.structuredContent.ok -and $check.structuredContent.totals.modified -eq 1 -and
        [IO.File]::ReadAllText($target) -ceq 'stale') '识别目标同长度同时间改写且核验不写入'
    $sync = Invoke-RelaySmoke sync
    Assert-RelaySmoke ($sync.bytes -eq 5 -and [IO.File]::ReadAllText($target) -ceq 'third') '手动同步修复目标内容'

    $stamp = [IO.File]::GetLastWriteTimeUtc($target)
    [IO.File]::WriteAllText($target, 'stale')
    [IO.File]::SetLastWriteTimeUtc($target, $stamp)
    $observed = & $cli --project $project run pwsh -NoProfile -NonInteractive -Command 'Get-Content .\src\main.lua'
    Assert-RelaySmoke ($LASTEXITCODE -eq 0 -and $observed -ceq 'third') '复用清单时仍在调用前修复目标改写'
    Set-Content -LiteralPath "$work\client.log", "$work\server.log" -Value '旧 ready'
    $logs = @{ project_root = $project; paths = @('client.log','server.log'); from_end = $true }
    $base = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'read_changes'; arguments = $logs }
    Assert-RelaySmoke ($base.structuredContent.cursor -and !$base.structuredContent.items.Count) '双端游标跳过旧日志'
    $logs.Remove('from_end')
    $logs.cursor = $base.structuredContent.cursor
    Add-Content -LiteralPath "$work\client.log" -Value '新 ready'
    Add-Content -LiteralPath "$work\server.log" -Value 'server done'
    $matched = Invoke-RelaySmokeRpc 'tools/call' @{
        name = 'wait_for_content'
        arguments = $logs + @{ patterns = @('ready','done'); timeout_ms = 1200 }
    }
    Assert-RelaySmoke (!$matched.isError -and !$matched.structuredContent.timed_out -and
        $matched.structuredContent.items.Count -eq 2 -and $matched.structuredContent.items.text -contains 'server done' -and
        $matched.structuredContent.items.text -contains '新 ready') '等待双端任一关键字命中'
    $logs.cursor = $matched.structuredContent.cursor
    $next = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'read_changes'; arguments = $logs }
    Assert-RelaySmoke (!$next.isError -and !$next.structuredContent.items.Count) '续读不重复返回已消费内容'
    $held = [IO.File]::Open($source, 'Open', 'ReadWrite', 'None')
    try {
        $blocked = & $cli --json --project $project run pwsh -NoProfile -NonInteractive -Command 'Set-Content unexpected ran'
        Assert-RelaySmoke ($LASTEXITCODE -ne 0 -and ($blocked | ConvertFrom-Json).error.code -eq 'SYNC_BLOCKED' -and
            !(Test-Path -LiteralPath "$work\unexpected")) '同步失败时拒绝派发'
        $blocked = Invoke-RelaySmokeRpc 'tools/call' $call
        Assert-RelaySmoke ($blocked.isError -and $blocked.structuredContent.error.code -eq 'SYNC_BLOCKED' -and
            @(Get-Content -LiteralPath "$work\calls.txt").Count -eq 1) '文件占用时不调用下游工具'
        $tail = Invoke-RelaySmoke observe tail_file --args '{"path":"server.log","line_count":1}'
        Assert-RelaySmoke ($tail.text.Trim() -ceq 'server done') '同步受阻时仍能通过 CLI 查询日志'
        $batch = Invoke-RelaySmokeRpc 'tools/call' @{
            name = 'batch_read'
            arguments = @{ project_root = $project; requests = @(
                @{ tool = 'file_info'; arguments = @{ path = 'absent' } }
                @{ tool = 'tail_file'; arguments = @{ path = 'client.log'; line_count = 1 } }
            ) }
        }
        Assert-RelaySmoke (!$batch.isError -and !$batch.structuredContent.results[0].ok -and
            $batch.structuredContent.results[1].result.text.Trim() -ceq '新 ready') '批量读取逐项返回失败与成功'
    } finally {
        $held.Dispose()
    }

    $null = Invoke-RelaySmoke sync
    Assert-RelaySmoke ((Invoke-RelaySmoke tools servers).items.name -contains 'fixture' -and
        (Invoke-RelaySmoke tools list fixture).items.name -contains 'probe' -and
        (Invoke-RelaySmoke tools describe fixture probe).inputSchema.required -contains 'message') 'CLI 查询下游工具'
    $direct = '{"action":"start","message":"direct"}' |
        & $cli --json --project $project tools call fixture probe --stdin --wait --timeout 10 | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 0 -and $direct.structuredContent.status -eq 'completed' -and
        $direct.content[0].text -ceq 'direct') 'CLI 标准输入与同步等待'
    $alert = Invoke-RelaySmoke tools call fixture probe --wait --args '{"action":"start","message":"blocked"}'
    Assert-RelaySmoke ($alert.structuredContent.alert.blocking) '遇到阻塞弹窗立即返回'
    $hold = $probe.Clone()
    $hold.arguments = @{ message = 'hold'; action = 'start' }
    $hold.wait = $true
    $id = Invoke-RelaySmokeRpc 'tools/call' @{ name = 'call_tool'; arguments = $hold } -Defer
    try {
        for ($i = 0; $i -lt 100 -and !(Test-Path -LiteralPath "$work\waiting"); $i++) {
            Start-Sleep -Milliseconds 50
        }
        Assert-RelaySmoke (Test-Path -LiteralPath "$work\waiting") 'MCP 已进入下游等待'
        $busy = & $cli --json --project $project stop --if-idle --if-epoch $session.epoch | ConvertFrom-Json
        Assert-RelaySmoke ($LASTEXITCODE -eq 4 -and $busy.error.code -eq 'BUSY') '条件停止拒绝取消等待中调用'
    } finally {
        Set-Content -LiteralPath "$work\release" -Value yes
    }
    $done = Receive-RelaySmokeRpc $id
    $calls = Get-Content -LiteralPath "$work\calls.txt"
    Assert-RelaySmoke ($done.structuredContent.status -eq 'completed' -and
        ($calls -join ',') -ceq '本轮调用,start/direct,wait/direct,start/blocked,start/hold,wait/hold') '仅执行显式等待且不重放原操作'
    $timeout = & $cli --json --project $project tools call fixture probe --wait --timeout 1 `
        --args '{"action":"start","message":"timeout"}' | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 124 -and $timeout.structuredContent.status -eq 'pending' -and
        $timeout._meta.'devrelay/wait'.reason -eq 'timeout') '超时保留最后一次 pending'
    $stats = Invoke-RelaySmoke stats
    $measured = @($stats.recent | Where-Object { $_.operation -eq 'call_tool fixture.probe' -and $null -ne $_.downstream_ms })
    Assert-RelaySmoke ($measured.Count -gt 0 -and @($measured | Where-Object {
        $_.manifest_reused -and $_.sync.manifest_bytes -eq 66 -and $_.sync.source_reused -gt 0 -and $_.sync.target_reused -gt 0
    }).Count -gt 0) '下游计时与双端清单复用'
    Assert-RelaySmoke ($stats.calls -gt 0 -and $stats.failures -gt 0 -and $stats.recent.Count -gt 0 -and
        $null -ne $stats.p95_ms -and $null -ne $stats.sync_ms) '项目统计保留数量、失败与耗时'

    Remove-Item -LiteralPath $source
    $null = Invoke-RelaySmoke sync
    Assert-RelaySmoke (!(Test-Path -LiteralPath "$work\src\main.lua")) '恢复同步后删除目标旧文件'
    Assert-RelaySmoke ((Invoke-RelaySmoke stop --if-epoch $session.epoch --if-idle).state -eq 'closed' -and
        (Invoke-RelaySmoke stop).already_closed) '仅在当前会话空闲时结束与重复结束'
    Set-Content -LiteralPath "$project\devrelay.toml" -Value @"
version = 1
device = "smoke"
[test]
remote_workdir = $(ConvertTo-Json -InputObject $work -Compress)
[hooks]
before_test = "prepare.ps1"
after_test = "cleanup.ps1"
"@
    $closed = & $cli --json --project $project upload empty | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 4 -and $closed.error.code -eq 'NO_ACTIVE_TEST') '无活动会话时禁止传输'
    $closed = & $cli --json --project $project record start --window-id invalid-window | ConvertFrom-Json
    Assert-RelaySmoke ($LASTEXITCODE -eq 4 -and $closed.error.code -eq 'NO_ACTIVE_TEST') '录屏不会自动开启项目会话'
    $hooks = Get-Content -LiteralPath "$project\devrelay.toml" -Raw
    Set-Content -LiteralPath "$project\devrelay.toml" -Value ($hooks.Split('[hooks]')[0])
    $null = Invoke-RelaySmoke start
    $standalone = Invoke-RelaySmoke upload empty 'new/folder/empty'
    Assert-RelaySmoke ($standalone.verified -and (Test-Path -LiteralPath "$work\new\folder\empty")) '无映射会话与创建父目录'
    $null = Invoke-RelaySmoke stop
    Set-Content -LiteralPath "$project\devrelay.toml" -Value $hooks
    Set-Content -LiteralPath "$work\prepare.ps1" -Value @(
        'Set-Content -LiteralPath running -Value yes'
        'Start-Sleep -Seconds 10'
        'Set-Content -LiteralPath unexpected -Value yes'
    )
    Set-Content -LiteralPath "$work\cleanup.ps1" -Value 'Add-Content -LiteralPath cleaned -Value ok'
    $start = Start-Process -FilePath $cli -WindowStyle Hidden -PassThru -WorkingDirectory $project -ArgumentList '--json', 'start' `
        -RedirectStandardOutput "$lab\start.log" -RedirectStandardError "$lab\start.err"
    for ($i = 0; $i -lt 100 -and !$start.HasExited -and !(Test-Path -LiteralPath "$work\running"); $i++) {
        Start-Sleep -Milliseconds 80
    }
    Assert-RelaySmoke (Test-Path -LiteralPath "$work\running") '准备脚本进入执行'
    $stopped = Invoke-RelaySmoke stop
    Assert-RelaySmoke ($stopped.state -eq 'closed' -and $start.WaitForExit(5000) -and $start.ExitCode -eq 130 -and
        !(Test-Path -LiteralPath "$work\unexpected") -and
        (@(Get-Content -LiteralPath "$work\cleaned") -join ',') -ceq 'ok') '停止中断准备并清理一次'
    $revoked = Invoke-RelaySmoke unpair smoke
    Assert-RelaySmoke ($revoked.local_removed -and $revoked.remote_revoked) '两端撤销'
} finally {
    $env:DEVRELAY_HOME = $oldHome
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    if ($mcp) {
        $mcp.StandardInput.Close()
        if (!$mcp.WaitForExit(2000)) { $mcp.Kill($true); $mcp.WaitForExit() }
        $mcp.Dispose()
    }
    if ($node) {
        if (!$node.HasExited) { $node.Kill($true) }
        $node.WaitForExit()
        $node.Dispose()
    }
    Get-Process -Name DevRelayNode -ErrorAction SilentlyContinue |
        Where-Object Path -EQ $exe | ForEach-Object { $_.Kill(); $_.WaitForExit() }
    Get-Process -Name DevRelay -ErrorAction SilentlyContinue |
        Where-Object Path -EQ $cli | ForEach-Object { $_.Kill(); $_.WaitForExit() }
    if (Test-Path -LiteralPath $lab) {
        $item = Get-Item -LiteralPath $lab -Force
        if ($item.FullName -ne $lab -or $item.Parent.FullName -ne $parent -or $item.LinkType) { throw '临时目录已改变' }
        Remove-Item -LiteralPath $item.FullName -Recurse -Force
    }
}
