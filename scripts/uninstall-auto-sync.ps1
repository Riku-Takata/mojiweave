# Remove the MojiWeave auto-sync Windows Scheduled Task.
param(
    [string]$TaskName = "MojiWeave-AutoSync"
)

$ErrorActionPreference = "Stop"
if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    Write-Host "Removed scheduled task '$TaskName'."
} else {
    Write-Host "Scheduled task '$TaskName' was not installed."
}
