# Start AI-IME Engine (release) truly detached via WMI Win32_Process Create
# so it survives parent shell / job object termination with no visible console window.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root "target\release\ime-engine.exe"
$logDir = Join-Path $root "logs"
New-Item -ItemType Directory -Path $logDir -Force | Out-Null

# Stop only the normal IME engine (preserve any `--sync-server` hub process on the same PC)
$existing = Get-CimInstance Win32_Process -Filter "Name='ime-engine.exe'" -ErrorAction SilentlyContinue
foreach ($p in $existing) {
    $cmd = [string]$p.CommandLine
    if ($cmd -match '(?i)(?:^|\s)--sync-server(?:\s|$)') {
        continue
    }
    Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 200

$startup = New-CimInstance -ClassName Win32_ProcessStartup -Property @{ ShowWindow = [uint16]0 } -ClientOnly
$res = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = "`"$exe`""
    CurrentDirectory = $root
    ProcessStartupInformation = $startup
}

if ($res.ReturnValue -ne 0) {
    throw "Failed to launch ime-engine.exe via WMI (ReturnValue=$($res.ReturnValue))"
}

Write-Host "Started ai-ime engine detached (PID=$($res.ProcessId))"
