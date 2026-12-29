# Register AI-IME TSF DLL (Run as Administrator)
param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug"
)

$dllPath = Join-Path $PSScriptRoot "..\target\$Profile\ai_ime_tip.dll"
$dllPath = (Resolve-Path $dllPath).Path

Write-Host "Registering TSF DLL: $dllPath"
regsvr32.exe $dllPath
