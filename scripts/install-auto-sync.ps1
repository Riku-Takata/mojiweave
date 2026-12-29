# Register a Windows Scheduled Task to run scripts/auto-sync.ps1 at logon and every 5 minutes.
param(
    [int]$IntervalMinutes = 5,
    [string]$TaskName = "MojiWeave-AutoSync"
)

$ErrorActionPreference = "Stop"
$scriptPath = Join-Path $PSScriptRoot "auto-sync.ps1"
if (-not (Test-Path $scriptPath)) {
    throw "auto-sync.ps1 not found at $scriptPath"
}

$action = New-ScheduledTaskAction `
    -Execute "C:\WINDOWS\System32\conhost.exe" `
    -Argument "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$scriptPath`""

$logonTrigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$repeatTrigger = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) `
    -RepetitionInterval (New-TimeSpan -Minutes $IntervalMinutes) `
    -RepetitionDuration (New-TimeSpan -Days 3650)

$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -MultipleInstances IgnoreNew `
    -ExecutionTimeLimit (New-TimeSpan -Minutes 15)

$principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $action `
    -Trigger @($logonTrigger, $repeatTrigger) `
    -Settings $settings `
    -Principal $principal `
    -Description "Safely fast-forward MojiWeave main and rebuild ime-engine when updated." `
    -Force | Out-Null

Write-Host "Registered scheduled task '$TaskName' (every $IntervalMinutes min + at logon)."
