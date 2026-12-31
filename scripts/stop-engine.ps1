# Stop AI-IME Engine (preserve any `--sync-server` hub process running on the same PC)
$procs = Get-CimInstance Win32_Process -Filter "Name='ime-engine.exe'" -ErrorAction SilentlyContinue
$stopped = 0
foreach ($p in $procs) {
    $cmd = [string]$p.CommandLine
    if ($cmd -match '(?i)(?:^|\s)--sync-server(?:\s|$)') {
        continue
    }
    Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    $stopped++
}
if ($stopped -gt 0) {
    Write-Host "Stopped ai-ime engine ($stopped process(es))."
} else {
    Write-Host "Stopped ai-ime engine."
}
