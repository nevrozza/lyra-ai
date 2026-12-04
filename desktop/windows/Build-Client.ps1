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
    'AMD64' { $rustTarget = 'x86_64-pc-windows-msvc'; $rid = 'win-x64' }
    'ARM64' { $rustTarget = 'aarch64-pc-windows-msvc'; $rid = 'win-arm64' }
    default { throw "Unsupported architecture: $arch" }
}
# dotnet.exe can be installed with only a runtime. Verify the SDK before
# spending time on the frontend and Rust builds.
$dotnet = Get-Command dotnet.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
$sdkHint = 'Install the .NET 8 SDK: winget install --id Microsoft.DotNet.SDK.8 --exact. Then reopen the terminal and run dotnet --list-sdks.'
if (!$dotnet) { throw $sdkHint }
$sdks = @(& $dotnet.Source --list-sdks)
if ($LASTEXITCODE -ne 0 -or !($sdks -match '^\s*(?:8|9|[1-9][0-9]+)\.\d+\.\d+')) {
    throw "No compatible .NET SDK found at $($dotnet.Source). $sdkHint"
}
Push-Location $root
try {
    $sdk = @(& $dotnet.Source --version)
    if ($LASTEXITCODE -ne 0 -or !($sdk -match '^\s*(?:8|9|[1-9][0-9]+)\.\d+\.\d+')) {
        throw "The selected .NET SDK cannot target .NET 8. $sdkHint"
    }
} finally { Pop-Location }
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
    $dotnetCache = (Join-Path $target 'dotnet').Replace('\','/')
    Invoke-Build $dotnet.Source @('publish','desktop/windows/LyraClient.csproj','-c','Release','-r',$rid,'--self-contained','true',"-p:BaseIntermediateOutputPath=$dotnetCache/obj/","-p:BaseOutputPath=$dotnetCache/bin/",'-o',$app)
    Copy-Item -LiteralPath (Join-Path $target "rust\$rustTarget\release\lyra-client.exe") -Destination $app
    Set-Content -LiteralPath (Join-Path $app $marker) -Value 'Lyra Client' -Encoding ASCII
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
