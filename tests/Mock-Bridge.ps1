#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Text.Encoding]::UTF8
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$tool = @{
    name = 'probe'
    description = '读取测试副本内容并记录调用次数'
    inputSchema = @{
        type = 'object'
        required = @('message')
        properties = @{
            message = @{ type = 'string' }
            action = @{ type = 'string'; enum = @('start', 'wait') }
        }
    }
}

while ($null -ne ($line = [Console]::ReadLine())) {
    $request = $line | ConvertFrom-Json -AsHashtable
    if (!$request.Contains('id')) { continue }
    $result = switch ($request.method) {
        'initialize' {
            @{
                protocolVersion = $request.params.protocolVersion
                serverInfo = @{ name = 'mock-bridge'; version = '1.0.0' }
                capabilities = @{ tools = @{} }
            }
        }
        'tools/list' { @{ tools = @($tool) } }
        'tools/call' {
            if ($request.params.name -ne 'probe') { throw '未知工具' }
            $cwd = (Get-Location).Path
            if ($cwd -ne $env:DEVRELAY_SMOKE_WORK) { throw '错误的工作目录' }
            $message = $request.params.arguments.message
            $action = $request.params.arguments.action
            $entry = if ($action) { "$action/$message" } else { $message }
            Add-Content -LiteralPath "$cwd\calls.txt" -Value $entry
            if ($entry -eq 'wait/hold') {
                Set-Content -LiteralPath "$cwd\waiting" -Value yes
                for ($i = 0; $i -lt 200 -and !(Test-Path -LiteralPath "$cwd\release"); $i++) {
                    Start-Sleep -Milliseconds 50
                }
                if (!(Test-Path -LiteralPath "$cwd\release")) { throw '等待未被释放' }
            }
            $body = if ($action -eq 'start' -or $entry -eq 'wait/timeout') {
                @{
                    status = 'pending'
                    alert = @{ system = 'available'; blocking = $message -eq 'blocked' }
                    next = @{ kind = 'call'; tool = 'probe'; arguments = @{ action = 'wait'; message = $message } }
                }
            } else {
                @{ status = 'completed'; cwd = $cwd; source = Get-Content -LiteralPath "$cwd\src\main.lua" -Raw }
            }
            @{
                content = @(@{ type = 'text'; text = $message })
                structuredContent = $body
                isError = $false
            }
        }
        'ping' { @{} }
        default { throw '未知请求' }
    }
    $response = @{ jsonrpc = '2.0'; id = $request.id; result = $result }
    [Console]::WriteLine(($response | ConvertTo-Json -Compress -Depth 16))
}
