# Remove Windows login auto-start for AI-IME Engine
$startupDir = [Environment]::GetFolderPath("Startup")
$vbsPath = Join-Path $startupDir "ai-ime-engine.vbs"
if (Test-Path $vbsPath) {
    Remove-Item $vbsPath -Force
    Write-Host "Removed login auto-start: $vbsPath"
} else {
    Write-Host "Login auto-start was not installed."
}
