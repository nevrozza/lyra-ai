[CmdletBinding()]
param([switch]$Install)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$target = Join-Path $root 'target\windows-client'
$stage = Join-Path $target ('.build-' + [Guid]::NewGuid().ToString('N'))
$bundle = Join-Path $target 'Lyra Client'
$marker = '.lyra-client-bundle'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\Lyra Client'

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
foreach ($tool in @('cargo.exe','npm.cmd','dotnet.exe')) {
    if (!(Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Install $tool first." }
}
Assert-BundleDestination $bundle
if ($Install) {
    Assert-BundleDestination $installDir
    if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) {
        throw 'Quit Lyra Client from the tray before installation.'
    }
}
[void][IO.Directory]::CreateDirectory($stage)
Push-Location $root
try {
    Invoke-Build 'npm.cmd' @('--prefix','frontend','run','prepare:ui')
    Invoke-Build 'cargo.exe' @('build','--release','--locked','-p','lyra-client','--bin','lyra-client','--target',$rustTarget,'--target-dir',(Join-Path $target 'rust'))
    $app = Join-Path $stage 'app'
    Invoke-Build 'dotnet.exe' @('publish','desktop/windows/LyraClient.csproj','-c','Release','-r',$rid,'--self-contained','true','-o',$app)
    Copy-Item -LiteralPath (Join-Path $target "rust\$rustTarget\release\lyra-client.exe") -Destination $app
    Set-Content -LiteralPath (Join-Path $app $marker) -Value 'Lyra Client' -Encoding ASCII
    Publish-Bundle $app $bundle
    Write-Host "Built: $bundle\LyraClient.exe"
    if ($Install) {
        # The installed binaries are independent of Compute and the Client's
        # credential/project/runtime directories. No administrator required.
        if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) {
            throw 'Quit Lyra Client from the tray before installation.'
        }
        Publish-Bundle $app $installDir
        $desktop = [Environment]::GetFolderPath('DesktopDirectory')
        $shell = New-Object -ComObject WScript.Shell
        $shortcut = $shell.CreateShortcut((Join-Path $desktop 'Lyra Client.lnk'))
        $shortcut.TargetPath = Join-Path $installDir 'LyraClient.exe'
        $shortcut.WorkingDirectory = $installDir
        $shortcut.Save()
        Write-Host "Installed: $installDir\LyraClient.exe"
    }
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
