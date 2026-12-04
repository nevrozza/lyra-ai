[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$target = Join-Path $root 'target\windows-client'
$stage = Join-Path $target ('.build-' + [Guid]::NewGuid().ToString('N'))
$bundle = Join-Path $target 'bin'
$marker = '.lyra-client-bundle'

function Invoke-Build([string]$Executable, [string[]]$Arguments) {
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Executable failed (exit $LASTEXITCODE)." }
}
function Assert-BundleDestination([string]$Destination) {
    if (Test-Path -LiteralPath $Destination) {
        $item = Get-Item -LiteralPath $Destination -Force
        if (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            !(Test-Path -LiteralPath (Join-Path $Destination $marker) -PathType Leaf)) {
            throw "Refusing to overwrite an unrelated directory: $Destination"
        }
    }
}
function Publish-Bundle([string]$Source, [string]$Destination) {
    Assert-BundleDestination $Destination
    $parent = Split-Path -Parent $Destination
    [void][IO.Directory]::CreateDirectory($parent)
    $pending = Join-Path $parent ('.lyra-client-new-' + [Guid]::NewGuid().ToString('N'))
    $backup = Join-Path $parent ('.lyra-client-old-' + [Guid]::NewGuid().ToString('N'))
    try {
        Copy-Item -LiteralPath $Source -Destination $pending -Recurse
        if (!(Test-Path -LiteralPath (Join-Path $pending 'LyraClient.exe') -PathType Leaf) -or
            !(Test-Path -LiteralPath (Join-Path $pending 'lyra-client.exe') -PathType Leaf)) {
            throw 'Incomplete Client bundle.'
        }
        if (Test-Path -LiteralPath $Destination) {
            [IO.Directory]::Move($Destination, $backup)
        }
        try { [IO.Directory]::Move($pending, $Destination) }
        catch {
            if ((Test-Path -LiteralPath $backup) -and !(Test-Path -LiteralPath $Destination)) {
                [IO.Directory]::Move($backup, $Destination)
            }
            throw
        }
        if (Test-Path -LiteralPath $backup) {
            try { Remove-Item -LiteralPath $backup -Recurse -Force }
            catch { Write-Warning "Installed successfully; old build remains at $backup" }
        }
    } finally {
        if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending -Recurse -Force }
    }
}
if ($env:OS -ne 'Windows_NT') { throw 'Build on Windows.' }
$arch = $env:PROCESSOR_ARCHITEW6432
if (!$arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
switch ($arch) {
    'AMD64' { $rustTarget = 'x86_64-pc-windows-msvc' }
    'ARM64' { $rustTarget = 'aarch64-pc-windows-msvc' }
    default { throw "Unsupported architecture: $arch" }
}
# The OS already includes the .NET Framework 4.x WinForms compiler.
$csc = Join-Path ([Runtime.InteropServices.RuntimeEnvironment]::GetRuntimeDirectory()) 'csc.exe'
if (!(Test-Path -LiteralPath $csc -PathType Leaf)) { throw 'Windows .NET Framework compiler is missing. Enable .NET Framework 4.8.' }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes, WindowsBase
$references = @('System.dll','System.Core.dll','System.Windows.Forms.dll','System.Drawing.dll',
    [Windows.Automation.AutomationElement].Assembly.Location,
    [Windows.Automation.ControlType].Assembly.Location,
    [System.Windows.Rect].Assembly.Location)
foreach ($tool in @('cargo.exe','npm.cmd')) {
    if (!(Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Install $tool first." }
}
Assert-BundleDestination $bundle
if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) {
    throw 'Quit Lyra Client from the tray before rebuilding.'
}
[void][IO.Directory]::CreateDirectory($stage)
Push-Location $root
try {
    Invoke-Build 'npm.cmd' @('--prefix','frontend','run','prepare:ui')
    Invoke-Build 'cargo.exe' @('build','--release','--locked','-p','lyra-client','--bin','lyra-client','--target',$rustTarget,'--target-dir',(Join-Path $target 'rust'))
    $app = Join-Path $stage 'app'
    [void][IO.Directory]::CreateDirectory($app)
    $arguments = @('/nologo','/target:winexe','/optimize+',"/out:$app\LyraClient.exe","/win32icon:$root\assets\lyra.ico")
    $arguments += @($references | ForEach-Object { "/reference:$_" })
    $arguments += @((Join-Path $PSScriptRoot 'Program.cs'),(Join-Path $root 'windows\BrowserTab.cs'))
    Invoke-Build $csc $arguments
    Copy-Item -LiteralPath (Join-Path $target "rust\$rustTarget\release\lyra-client.exe") -Destination $app
    Set-Content -LiteralPath (Join-Path $app $marker) -Value 'Lyra Client' -Encoding ASCII
    $revision = ''
    if ((Test-Path -LiteralPath (Join-Path $root '.git')) -and (Get-Command git.exe -ErrorAction SilentlyContinue)) {
        $changes = & git.exe -C $root status --porcelain --untracked-files=no
        if ($LASTEXITCODE -eq 0 -and !$changes) {
            $head = & git.exe -C $root rev-parse --verify HEAD
            if ($LASTEXITCODE -eq 0 -and $head -cmatch '^[0-9a-f]{40}
    if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) {
        throw 'Quit Lyra Client from the tray before replacing the build.'
    }
    Publish-Bundle $app $bundle
    Set-Content -LiteralPath (Join-Path $target 'Start-Client.cmd') -Encoding ASCII -Value '@echo off', 'start "" "%~dp0bin\LyraClient.exe"'
    Write-Host "Built: $bundle\LyraClient.exe"
    # Build and shortcut share the same portable directory.
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut((Join-Path $target 'Lyra Client.lnk'))
    $shortcut.TargetPath = Join-Path $target 'Start-Client.cmd'
    $shortcut.IconLocation = (Join-Path $bundle 'LyraClient.exe') + ',0'
    $shortcut.WorkingDirectory = $target
    $shortcut.Save()
    Write-Host "Shortcut: $target\Lyra Client.lnk"
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
) { $revision = $head }
        }
    }
    Set-Content -LiteralPath (Join-Path $app 'source-revision.txt') -Value ([string]$revision) -Encoding ASCII
    if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) {
        throw 'Quit Lyra Client from the tray before replacing the build.'
    }
    Publish-Bundle $app $bundle
    Set-Content -LiteralPath (Join-Path $target 'Start-Client.cmd') -Encoding ASCII -Value '@echo off', 'start "" "%~dp0bin\LyraClient.exe"'
    Write-Host "Built: $bundle\LyraClient.exe"
    # Build and shortcut share the same portable directory.
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut((Join-Path $target 'Lyra Client.lnk'))
    $shortcut.TargetPath = Join-Path $target 'Start-Client.cmd'
    $shortcut.IconLocation = (Join-Path $bundle 'LyraClient.exe') + ',0'
    $shortcut.WorkingDirectory = $target
    $shortcut.Save()
    Write-Host "Shortcut: $target\Lyra Client.lnk"
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
