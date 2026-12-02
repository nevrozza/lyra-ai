param(
    [Parameter(Mandatory)][string]$Cargo,
    [Parameter(Mandatory)][string]$Target
)
# Executed only by the local launcher in its existing kill-on-close build job.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$npm = Get-Command npm.cmd -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $npm) { throw 'React preview requires Node.js and npm on PATH. Install Node.js LTS and restart the launcher.' }
& $npm.Source --prefix $PSScriptRoot run prepare:ui
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Set-Location -LiteralPath $root
& $Cargo build --release --locked -p lyra-agent --bin lyra-agent --features react-ui --target-dir $Target
exit $LASTEXITCODE
