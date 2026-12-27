#Requires -Version 7.4
param(
    [ValidateSet('debug', 'release')]
    [string]$Build = 'debug'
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

function Assert-RelaySmoke([bool]$Condition, [string]$Check) {
    if (!$Condition) { throw "失败  $Check" }
    Write-Host "通过  $Check"
}

function Invoke-RelaySmoke {
    $result = & $cli --json --project $project @args
    if ($LASTEXITCODE) { throw ($result -join [Environment]::NewLine) }
    $result | ConvertFrom-Json -Depth 100
}

try {
    [IO.Directory]::CreateDirectory("$project\src") | Out-Null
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

    Set-Content -LiteralPath "$project\devrelay.toml" -Value $config.Replace('"smoke"', '"other"')
    Assert-RelaySmoke ((Invoke-RelaySmoke start).epoch -eq $session.epoch -and
        (Invoke-RelaySmoke sync --dry-run).bytes -eq 0) '更改配置后继续复用原会话和预览范围'
    Remove-Item -LiteralPath "$project\devrelay.toml"
    [IO.File]::WriteAllText($source, 'other')
    $out = & $cli --project $project run pwsh -NoProfile -NonInteractive -Command 'Get-Content .\src\main.lua; exit 37'
    Assert-RelaySmoke ($LASTEXITCODE -eq 37 -and $out -ceq 'other') '保存后立即读取与原始退出码'
    $held = [IO.File]::Open($source, 'Open', 'ReadWrite', 'None')
    try {
        $blocked = & $cli --json --project $project run pwsh -NoProfile -NonInteractive -Command 'Set-Content unexpected ran'
        Assert-RelaySmoke ($LASTEXITCODE -ne 0 -and ($blocked | ConvertFrom-Json).error.code -eq 'SYNC_BLOCKED' -and
            !(Test-Path -LiteralPath "$work\unexpected")) '同步失败时拒绝派发'
    } finally {
        $held.Dispose()
    }

    Remove-Item -LiteralPath $source
    $null = Invoke-RelaySmoke sync
    Assert-RelaySmoke (!(Test-Path -LiteralPath "$work\src\main.lua")) '恢复同步后删除目标旧文件'
    Assert-RelaySmoke ((Invoke-RelaySmoke stop).state -eq 'closed' -and (Invoke-RelaySmoke stop).already_closed) '重复结束'
    $revoked = Invoke-RelaySmoke unpair smoke
    Assert-RelaySmoke ($revoked.local_removed -and $revoked.remote_revoked) '两端撤销'
} finally {
    $env:DEVRELAY_HOME = $oldHome
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    if ($node) {
        if (!$node.HasExited) { $node.Kill($true) }
        $node.WaitForExit()
        $node.Dispose()
    }
    Get-Process -Name DevRelay -ErrorAction SilentlyContinue |
        Where-Object Path -EQ $cli | ForEach-Object { $_.Kill(); $_.WaitForExit() }
    if (Test-Path -LiteralPath $lab) {
        $item = Get-Item -LiteralPath $lab -Force
        if ($item.FullName -ne $lab -or $item.Parent.FullName -ne $parent -or $item.LinkType) { throw '临时目录已改变' }
        Remove-Item -LiteralPath $item.FullName -Recurse -Force
    }
}
