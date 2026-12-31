$ErrorActionPreference = 'Stop'
$dir = Join-Path ([System.IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $dir | Out-Null
try {
    $params = @{
        Staged = Join-Path $dir 'staged.dll'
        Installed = Join-Path $dir 'installed.dll'
        LockPath = Join-Path $dir 'composition.lock'
    }
    $script = Join-Path $PSScriptRoot 'update-tip.ps1'
    [IO.File]::WriteAllText($params.Installed, 'old')
    [IO.File]::WriteAllText($params.Staged, 'new')
    $guard = [IO.File]::Open($params.LockPath, 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
    try {
        if (& $script @params) { throw 'Update replaced DLL while composing' }
        if ([IO.File]::ReadAllText($params.Installed) -ne 'old') { throw 'Lost previous DLL' }
    } finally {
        $guard.Dispose()
    }
    if (!(& $script @params)) { throw 'Retry failed' }
    if ([IO.File]::ReadAllText($params.Installed) -ne 'new') { throw 'Wrong DLL' }
    if ([IO.File]::ReadAllText($params.Installed + '.previous') -ne 'old') { throw 'Backup failed' }
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force
}
