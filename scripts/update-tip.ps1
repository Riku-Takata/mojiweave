# Called only after cargo has built the TSF DLL in a separate target directory.
# Keep the registered path, ACL and running applications intact.
param(
    [Parameter(Mandatory)][string]$Staged,
    [Parameter(Mandatory)][string]$Installed,
    [Parameter(Mandatory)][string]$LockPath
)
$ErrorActionPreference = "Stop"
$guard = $null
try {
    $guard = [System.IO.File]::Open($LockPath, [System.IO.FileMode]::OpenOrCreate,
        [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
    if (!(Test-Path -LiteralPath $Installed -PathType Leaf)) {
        throw "No existing release DLL to update."
    }
    $backup = "$Installed.previous"
    [System.IO.File]::Replace($Staged, $Installed, $backup)
    return $true
} catch [System.IO.IOException], [System.UnauthorizedAccessException] {
    # A host may be using the old DLL. Leave it alone and retry next sync.
    return $false
} finally {
    if ($null -ne $guard) { $guard.Dispose() }
}
