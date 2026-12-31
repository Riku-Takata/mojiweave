# Safely keep a clean `main` checkout synced with `origin/main` and rebuild `ime-engine`
# with minimal downtime when engine sources change.
param(
    [string]$Branch = "main",
    [switch]$NoBuild
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$logDir = Join-Path $root "logs"
$logFile = Join-Path $logDir "auto-sync.log"
$prevLogFile = Join-Path $logDir "auto-sync.previous.log"
$lockFile = Join-Path $logDir "auto-sync.lock"
$pending = Join-Path $logDir "auto-sync.pending"
$installLock = $null

New-Item -ItemType Directory -Path $logDir -Force | Out-Null

function Write-SyncLog {
    param([string]$Message)
    if ((Test-Path $logFile) -and ((Get-Item $logFile).Length -gt 262144)) {
        Move-Item -Path $logFile -Destination $prevLogFile -Force
    }
    $ts = Get-Date -Format "yyyy-MM-dd HH:mm:ss"
    Add-Content -Path $logFile -Value "[$ts] $Message" -Encoding UTF8
}

# Prevent overlapping runs; reclaim stale locks older than 30 minutes.
if (Test-Path $lockFile) {
    $age = (Get-Date) - (Get-Item $lockFile).LastWriteTime
    if ($age.TotalMinutes -lt 30) {
        exit 0
    }
    Remove-Item -Path $lockFile -Force -ErrorAction SilentlyContinue
}

try {
    Set-Content -Path $lockFile -Value "$PID" -Encoding ASCII

    Push-Location $root
    try {
        $currentBranch = (& git rev-parse --abbrev-ref HEAD 2>$null).Trim()
        if ($LASTEXITCODE -ne 0 -or $currentBranch -ne $Branch) {
            exit 0
        }

        $dirty = & git status --porcelain 2>$null
        if ($LASTEXITCODE -ne 0 -or ($dirty -and $dirty.Count -gt 0)) {
            exit 0
        }

        & git fetch --quiet origin $Branch 2>$null
        if ($LASTEXITCODE -ne 0) {
            Write-SyncLog "WARN: git fetch origin $Branch failed (offline or auth error)."
            exit 0
        }

        $localHead = (& git rev-parse HEAD).Trim()
        $remoteHead = (& git rev-parse "origin/$Branch").Trim()
        # The previous updater may already have pulled this revision without
        # installing the DLL. Track the applied client revision independently.
        $tipDll = Join-Path $root "target\release\ai_ime_tip.dll"
        $tipStamp = Join-Path $logDir "auto-sync.tip-revision"
        $tipRevision = & git log -1 --format=%H "origin/$Branch" -- crates/ime-tip crates/protocol Cargo.lock Cargo.toml
        if ($LASTEXITCODE -ne 0 -or !$tipRevision) { exit 1 }
        $tipChanged = (Test-Path -LiteralPath $tipDll) -and (
            !(Test-Path -LiteralPath $tipStamp) -or ((Get-Content $tipStamp -Raw).Trim() -ne $tipRevision))
        if ($localHead -eq $remoteHead -and !(Test-Path $pending) -and !$tipChanged) {
            exit 0
        }

        & git merge-base --is-ancestor $localHead $remoteHead 2>$null
        if ($LASTEXITCODE -ne 0) {
            Write-SyncLog "SKIP: local $Branch ($localHead) has diverged from origin/$Branch ($remoteHead)."
            exit 0
        }

        $changedFiles = & git diff --name-only "$localHead..$remoteHead"
        & git pull --ff-only --quiet origin $Branch
        if ($LASTEXITCODE -ne 0) {
            Write-SyncLog "ERROR: git pull --ff-only failed ($localHead -> $remoteHead)."
            exit 1
        }

        Write-SyncLog "UPDATED: $localHead -> $remoteHead ($($changedFiles.Count) files)"

        if ($NoBuild) {
            exit 0
        }

        $needsEngineRebuild = Test-Path $pending
        foreach ($f in $changedFiles) {
            if ($f -match '^(crates/ime-engine/|crates/protocol/|Cargo\.toml$|Cargo\.lock$)') {
                $needsEngineRebuild = $true
            }
        }

        if ($needsEngineRebuild) {
            Set-Content -Path $pending -Value $remoteHead -Encoding ASCII
            Write-SyncLog "BUILD: building ime-engine in staging target dir..."
            $stagingTarget = Join-Path $root "target\auto-sync-staging"
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = "Continue"
            try {
                $buildOut = & cargo build --release --locked -p ime-engine --target-dir $stagingTarget 2>&1
                $buildExit = $LASTEXITCODE
            } finally {
                $ErrorActionPreference = $prevEap
            }
            if ($buildExit -ne 0) {
                $tail = ($buildOut | ForEach-Object { "$_" } | Select-Object -Last 10) -join " | "
                Write-SyncLog "ERROR: cargo build failed: $tail"
                exit 1
            }

            $stagedExe = Join-Path $stagingTarget "release\ime-engine.exe"
            $releaseDir = Join-Path $root "target\release"
            $releaseExe = Join-Path $releaseDir "ime-engine.exe"
            New-Item -ItemType Directory -Path $releaseDir -Force | Out-Null

            try {
                $installLock = [System.IO.File]::Open((Join-Path $logDir "composition.lock"),
                    [System.IO.FileMode]::OpenOrCreate, [System.IO.FileAccess]::ReadWrite,
                    [System.IO.FileShare]::None)
            } catch [System.IO.IOException] {
                Write-SyncLog "DEFERRED: cannot acquire composition lock; retrying on next sync."
                exit 0
            }

            $allEngineProcs = @(Get-CimInstance Win32_Process -Filter "Name='ime-engine.exe'" -ErrorAction SilentlyContinue)
            $normalRunning = $false
            $hubProcs = @()
            foreach ($p in $allEngineProcs) {
                $cmd = [string]$p.CommandLine
                if ($cmd -match '(?i)(?:^|\s)--sync-server(?:\s|$)') {
                    $hubProcs += $p
                } else {
                    $normalRunning = $true
                }
            }

            if ($normalRunning) {
                & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "stop-engine.ps1") | Out-Null
            }
            $hubRestartCmds = @()
            foreach ($hp in $hubProcs) {
                if ($hp.CommandLine) {
                    $hubRestartCmds += [string]$hp.CommandLine
                }
                Stop-Process -Id $hp.ProcessId -Force -ErrorAction SilentlyContinue
            }
            if ($normalRunning -or $hubProcs.Count -gt 0) {
                Start-Sleep -Milliseconds 300
            }

            Copy-Item -Path $stagedExe -Destination $releaseExe -Force

            $restartedParts = @()
            if ($normalRunning) {
                & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "start-engine.ps1") | Out-Null
                $restartedParts += "ime-engine"
            }
            foreach ($hubCmd in $hubRestartCmds) {
                $startup = New-CimInstance -ClassName Win32_ProcessStartup -Property @{ ShowWindow = [uint16]0 } -ClientOnly
                $res = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
                    CommandLine = $hubCmd
                    CurrentDirectory = $root
                    ProcessStartupInformation = $startup
                }
                if ($res.ReturnValue -eq 0) {
                    $restartedParts += "sync-hub(PID=$($res.ProcessId))"
                } else {
                    Write-SyncLog "WARN: failed to restart sync-hub (ReturnValue=$($res.ReturnValue))"
                }
            }

            if ($restartedParts.Count -gt 0) {
                Write-SyncLog "RESTARTED: ime-engine.exe updated and restarted ($($restartedParts -join ', '))."
            } else {
                Write-SyncLog "BUILT: ime-engine.exe updated (engine was not running)."
            }
            Remove-Item -Path $pending -Force -ErrorAction SilentlyContinue
        }
        if ($tipChanged) {
            if ($null -ne $installLock) { $installLock.Dispose(); $installLock = $null }
            $stagingTarget = Join-Path $root "target\auto-sync-staging"
            & cargo build --release --locked -p ime-tip --target-dir $stagingTarget
            if ($LASTEXITCODE -ne 0) {
                Write-SyncLog "ERROR: TSF build failed; will retry."
                exit 1
            }
            $installed = & (Join-Path $PSScriptRoot "update-tip.ps1") `
                -Staged (Join-Path $stagingTarget "release\ai_ime_tip.dll") `
                -Installed $tipDll -LockPath (Join-Path $logDir "composition.lock")
            if ($installed) {
                Set-Content -Path $tipStamp -Value $tipRevision -Encoding ASCII
                Write-SyncLog "UPDATED: release TSF DLL. Already running hosts load it when reopened."
            } else {
                Write-SyncLog "DEFERRED: release TSF DLL busy or unavailable; will retry."
            }
        }
    } finally {
        if ($null -ne $installLock) { $installLock.Dispose() }
        Pop-Location
    }
} finally {
    Remove-Item -Path $lockFile -Force -ErrorAction SilentlyContinue
}
