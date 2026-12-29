# Stop AI-IME Engine
Stop-Process -Name "ime-engine" -Force -ErrorAction SilentlyContinue
Write-Host "Stopped ai-ime engine."
