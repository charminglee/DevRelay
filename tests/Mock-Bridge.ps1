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
        properties = @{ message = @{ type = 'string' } }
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
            Add-Content -LiteralPath "$cwd\calls.txt" -Value $message
            @{
                content = @(@{ type = 'text'; text = $message })
                structuredContent = @{ cwd = $cwd; source = Get-Content -LiteralPath "$cwd\src\main.lua" -Raw }
                isError = $false
            }
        }
        'ping' { @{} }
        default { throw '未知请求' }
    }
    $response = @{ jsonrpc = '2.0'; id = $request.id; result = $result }
    [Console]::WriteLine(($response | ConvertTo-Json -Compress -Depth 16))
}
