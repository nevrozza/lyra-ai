# Build only; no tray, engine or dashboard launch.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target\windows-compute'
$startup = [Threading.Mutex]::new($false,'Local\LyraAI.Startup')
$tray = [Threading.Mutex]::new($false,'Local\LyraAI.Tray')
$ownsStartup = $false
$ownsTray = $false
try {
    try { $ownsStartup = $startup.WaitOne(0) } catch [Threading.AbandonedMutexException] { $ownsStartup = $true }
    if (!$ownsStartup) { throw 'Compute startup or build is already in progress.' }
    try { $ownsTray = $tray.WaitOne(0) } catch [Threading.AbandonedMutexException] { $ownsTray = $true }
    if (!$ownsTray -or (Get-Process -Name 'lyra-agent' -ErrorAction SilentlyContinue)) {
        throw 'Quit Lyra Compute before rebuilding.'
    }
    $cargo = Get-Command cargo.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    $cargoPath = if ($cargo) { $cargo.Source } else { Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }
    if (!(Test-Path -LiteralPath $cargoPath -PathType Leaf)) { throw 'Install Rust/Cargo first.' }
    $env:PATH = "$(Split-Path -Parent $cargoPath);$env:PATH"
    & (Join-Path $PSHOME 'powershell.exe') -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'frontend\build.ps1') -Cargo $cargoPath -Target $target
    if ($LASTEXITCODE -ne 0) { throw "Compute build failed (exit $LASTEXITCODE)." }
    $exe = Join-Path $target 'release\lyra-agent.exe'
    if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Compute executable missing after build.' }
    $revision = ''
    if (Test-Path -LiteralPath (Join-Path $root '.git')) {
        $revision = & git.exe -C $root rev-parse --verify HEAD
        if ($LASTEXITCODE -ne 0) { $revision = '' }
        $changes = & git.exe -C $root status --porcelain --untracked-files=no
        if ($LASTEXITCODE -ne 0 -or $changes) { $revision = '' }
    }
    Set-Content -LiteralPath (Join-Path $target 'built-revision.txt') -Value ([string]$revision) -Encoding ASCII
    Set-Content -LiteralPath (Join-Path $target 'Start-Compute.cmd') -Encoding ASCII -Value '@echo off', 'start "Lyra Compute" "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0..\..\windows\Start-Compute.ps1" -HideStartupConsole -UseBuilt %*'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut((Join-Path $target 'Lyra Compute.lnk'))
    $shortcut.TargetPath = Join-Path $target 'Start-Compute.cmd'
    $shortcut.WorkingDirectory = $target
    $shortcut.IconLocation = (Join-Path $root 'assets\lyra.ico') + ',0'
    $shortcut.Description = 'Start Lyra Compute'
    $shortcut.Save()
    Write-Host "Built: $exe"
    Write-Host "Open manually: $target\Lyra Compute.lnk"
} finally {
    if ($ownsTray) { $tray.ReleaseMutex() }
    if ($ownsStartup) { $startup.ReleaseMutex() }
    $tray.Dispose()
    $startup.Dispose()
}
