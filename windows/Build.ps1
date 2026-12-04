# Public build entry points update the checkout once, then invoke its current scripts.
param([Parameter(Mandatory)][ValidateSet('Client','Compute')][string]$Application,[switch]$LocalBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (!$LocalBuild -and (Test-Path -LiteralPath (Join-Path $root '.git'))) {
    $git = Get-Command git.exe -CommandType Application -ErrorAction Stop
    $changes = & $git.Source -C $root status --porcelain --untracked-files=no
    if ($LASTEXITCODE -ne 0) { throw 'Could not check the Git working tree.' }
    if ($changes) {
        Write-Warning 'Local tracked changes detected. Skipping pull and building the working copy.'
    } else {
        Write-Host 'Updating source (git pull --ff-only)...'
        & $git.Source -C $root pull --ff-only --no-rebase --no-autostash
        if ($LASTEXITCODE -ne 0) { throw 'Git pull failed. Build stopped. Use -LocalBuild to explicitly build the existing checkout.' }
    }
} elseif (!$LocalBuild) {
    Write-Host 'Source archive: building existing files (no Git checkout).'
}
$script = if ($Application -eq 'Client') {'desktop\windows\Build-Client.ps1'} else {'windows\Build-Compute.ps1'}
# A pull may replace the actual build implementation. Start the new version.
& (Join-Path $PSHOME 'powershell.exe') -NoProfile -STA -ExecutionPolicy Bypass -File (Join-Path $root $script)
exit $LASTEXITCODE
