param(
    [string]$Address,
    [ValidateRange(1, 65535)]
    [int]$Port = 8789,
    [ValidateRange(1, 65535)]
    [int]$UiPort = 8790,
    [switch]$InstallRuntime,
    [switch]$StartRustingStrata
)

$ErrorActionPreference = 'Stop'

function Test-PrivateIPv4([string]$Value) {
    $ip = $null
    if (-not [Net.IPAddress]::TryParse($Value, [ref]$ip) -or
        $ip.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork -or
        $ip.ToString() -ne $Value) { return $false }
    $bytes = $ip.GetAddressBytes()
    return ($bytes[0] -eq 10 -or
        ($bytes[0] -eq 172 -and $bytes[1] -ge 16 -and $bytes[1] -le 31) -or
        ($bytes[0] -eq 192 -and $bytes[1] -eq 168) -or $bytes[0] -eq 127)
}

function Select-LanAddress {
    # Never choose a VPN, Hyper-V or tunnel interface by default. If there
    # are multiple physical LAN addresses, let the local owner choose.
    $candidates = @(foreach ($adapter in (Get-NetAdapter -Physical | Where-Object Status -eq 'Up')) {
        foreach ($ip in (Get-NetIPAddress -InterfaceIndex $adapter.ifIndex -AddressFamily IPv4 -AddressState Preferred -ErrorAction SilentlyContinue)) {
            if (-not $ip.SkipAsSource -and (Test-PrivateIPv4 $ip.IPAddress)) {
                [pscustomobject]@{ Address = $ip.IPAddress; Adapter = $adapter.Name }
            }
        }
    })
    $candidates = @($candidates | Sort-Object Address -Unique)
    if ($candidates.Count -eq 1) {
        Write-Host "Using LAN address $($candidates[0].Address) ($($candidates[0].Adapter))."
        return $candidates[0].Address
    }
    if ($candidates.Count -gt 1) {
        for ($i = 0; $i -lt $candidates.Count; $i++) {
            Write-Host "$($i + 1). $($candidates[$i].Address) ($($candidates[$i].Adapter))"
        }
        $choice = 0
        if ([int]::TryParse((Read-Host 'Select LAN interface number'), [ref]$choice) -and
            $choice -ge 1 -and $choice -le $candidates.Count) {
            return $candidates[$choice - 1].Address
        }
        throw 'No LAN interface selected.'
    }
    return (Read-Host 'Enter the private IPv4 address of this PC (127.0.0.1 for local testing)').Trim()
}

if (-not $Address) { $Address = Select-LanAddress }
if (-not (Test-PrivateIPv4 $Address)) { throw 'Use an explicit private IPv4 or loopback address, never 0.0.0.0.' }
if ($Port -eq $UiPort -and $Address.StartsWith('127.')) { throw 'RPC and owner UI ports must differ on loopback.' }

$dataParent = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { $env:USERPROFILE }
if (-not $dataParent) { throw 'Missing owner application data directory.' }
$selection = Join-Path $dataParent 'LyraAI\managed-compute-runtime.json'
if (-not (Test-Path -LiteralPath $selection) -and -not $InstallRuntime) {
    Write-Host 'Lyra needs a separate protected Pi runtime on this PC.'
    Write-Host 'The existing installer downloads official Pi from npm, verifies the dependency lock, and prepares AppContainer access.'
    if ((Read-Host 'Prepare this runtime now? [y/N]').Trim() -notmatch '^(y|yes)$') {
        throw 'Protected runtime preparation was not authorized.'
    }
    $InstallRuntime = $true
}

$cargo = Get-Command cargo.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
$cargoPath = if ($cargo) { $cargo.Source } else { Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }
if (-not (Test-Path -LiteralPath $cargoPath -PathType Leaf)) { throw 'Rust/Cargo is not installed or is not in PATH.' }

$launch = @('run', '--locked', '-p', 'lyra-agent', '--bin', 'lyra-agent', '--', '--paired-listen', "${Address}:$Port", '--paired-ui-port', "$UiPort")
if ($InstallRuntime) { $launch += '--paired-install-runtime' }
if ($StartRustingStrata) { $launch += '--paired-start-rustingstrata' }

# Deliberately run in the interactive console. No ordinary dashboard/tray
# fallback, no elevation or firewall/VPN changes, and no secret in arguments.
Push-Location -LiteralPath $PSScriptRoot
try {
    & $cargoPath @launch
    if ($LASTEXITCODE -ne 0) { throw "Protected compute exited with code $LASTEXITCODE." }
} finally {
    Pop-Location
}
