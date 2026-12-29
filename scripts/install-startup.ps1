# Install Windows login auto-start for AI-IME Engine (hidden, no console window)
$ErrorActionPreference = "Stop"
$startupDir = [Environment]::GetFolderPath("Startup")
$vbsPath = Join-Path $startupDir "ai-ime-engine.vbs"
$startScript = Join-Path $PSScriptRoot "start-engine.ps1"

$vbsContent = @"
Set sh = CreateObject("WScript.Shell")
sh.Run "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""$startScript""", 0, False
"@

Set-Content -Path $vbsPath -Value $vbsContent -Encoding ASCII
Write-Host "Installed login auto-start: $vbsPath"
