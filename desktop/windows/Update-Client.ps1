# Native owner-initiated update. Never called by MCP or browser HTTP.
[CmdletBinding()]
param([switch]$Check,[string]$ExpectedRevision,[int]$WaitForProcess)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$remote = 'https://github.com/nevrozza/lyra-ai.git'
$env:GIT_TERMINAL_PROMPT = '0'
function Assert-Checkout {
    $branch = & git.exe -C $root symbolic-ref --quiet --short HEAD
    if ($LASTEXITCODE -ne 0 -or $branch -cne 'main') { throw 'Switch the original checkout to main before updating.' }
    $changes = & git.exe -C $root status --porcelain --untracked-files=no
    if ($LASTEXITCODE -ne 0 -or $changes) { throw 'Finish local tracked changes before updating.' }
}
function Get-LatestRevision {
    $line = & git.exe -C $root -c http.lowSpeedLimit=100 -c http.lowSpeedTime=15 ls-remote --exit-code $remote refs/heads/main
    if ($LASTEXITCODE -ne 0) { throw 'Could not resolve GitHub main.' }
    if ($line -is [string] -and $line -cmatch '^([0-9a-f]{40})\s+refs/heads/main
}
try {
    Assert-Checkout
    if ($Check) { Get-LatestRevision; exit 0 }
    if ($ExpectedRevision -cnotmatch '^[0-9a-f]{40}$' -or $WaitForProcess -le 0) { throw 'Missing owner-confirmed update parameters.' }
    $parent = Get-Process -Id $WaitForProcess -ErrorAction SilentlyContinue
    if ($parent -and !$parent.WaitForExit(30000)) { throw 'The old tray has not exited.' }
    if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) { throw 'Close all Client instances before updating.' }
    Assert-Checkout
    Write-Host '[1/3] Updating source...'
    & git.exe -C $root fetch --no-tags $remote refs/heads/main
    if ($LASTEXITCODE -ne 0) { throw 'Fetch failed.' }
    $fetched = & git.exe -C $root rev-parse --verify FETCH_HEAD
    if ($LASTEXITCODE -ne 0 -or $fetched -cne $ExpectedRevision) { throw 'GitHub main changed. Open Client and check again.' }
    & git.exe -C $root merge --ff-only --no-autostash $ExpectedRevision
    if ($LASTEXITCODE -ne 0) { throw 'Fast-forward failed. No forced reset performed.' }
    $head = & git.exe -C $root rev-parse --verify HEAD
    if ($LASTEXITCODE -ne 0 -or $head -cne $ExpectedRevision) { throw 'Checkout has local commits; update cancelled.' }
    Write-Host '[2/3] Building Client...'
    & (Join-Path $PSHOME 'powershell.exe') -NoProfile -STA -ExecutionPolicy Bypass -File (Join-Path $root 'windows\Build.ps1') -Application Client -LocalBuild
    if ($LASTEXITCODE -ne 0) { throw 'Build failed; the previous bundle was not replaced.' }
    Write-Host '[3/3] Starting updated Client...'
    Start-Process -FilePath (Join-Path $root 'target\windows-client\bin\LyraClient.exe')
    exit 0
} catch {
    if ($Check) { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }
    Write-Host ('Update failed: ' + $_.Exception.Message) -ForegroundColor Red
    Write-Host 'Open the existing Client shortcut manually or rebuild from source.'
    Read-Host 'Press Enter to close'
    exit 1
}
) { return $Matches[1] }
    throw 'Unexpected GitHub main response.'
}
try {
    Assert-Checkout
    if ($Check) { Get-LatestRevision; exit 0 }
    if ($ExpectedRevision -cnotmatch '^[0-9a-f]{40}$' -or $WaitForProcess -le 0) { throw 'Missing owner-confirmed update parameters.' }
    $parent = Get-Process -Id $WaitForProcess -ErrorAction SilentlyContinue
    if ($parent -and !$parent.WaitForExit(30000)) { throw 'The old tray has not exited.' }
    if (Get-Process -Name 'LyraClient','lyra-client' -ErrorAction SilentlyContinue) { throw 'Close all Client instances before updating.' }
    Assert-Checkout
    Write-Host '[1/3] Updating source...'
    & git.exe -C $root fetch --no-tags $remote refs/heads/main
    if ($LASTEXITCODE -ne 0) { throw 'Fetch failed.' }
    $fetched = & git.exe -C $root rev-parse --verify FETCH_HEAD
    if ($LASTEXITCODE -ne 0 -or $fetched -cne $ExpectedRevision) { throw 'GitHub main changed. Open Client and check again.' }
    & git.exe -C $root merge --ff-only --no-autostash $ExpectedRevision
    if ($LASTEXITCODE -ne 0) { throw 'Fast-forward failed. No forced reset performed.' }
    $head = & git.exe -C $root rev-parse --verify HEAD
    if ($LASTEXITCODE -ne 0 -or $head -cne $ExpectedRevision) { throw 'Checkout has local commits; update cancelled.' }
    Write-Host '[2/3] Building Client...'
    & (Join-Path $PSHOME 'powershell.exe') -NoProfile -STA -ExecutionPolicy Bypass -File (Join-Path $root 'windows\Build.ps1') -Application Client -LocalBuild
    if ($LASTEXITCODE -ne 0) { throw 'Build failed; the previous bundle was not replaced.' }
    Write-Host '[3/3] Starting updated Client...'
    Start-Process -FilePath (Join-Path $root 'target\windows-client\bin\LyraClient.exe')
    exit 0
} catch {
    if ($Check) { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }
    Write-Host ('Update failed: ' + $_.Exception.Message) -ForegroundColor Red
    Write-Host 'Open the existing Client shortcut manually or rebuild from source.'
    Read-Host 'Press Enter to close'
    exit 1
}
