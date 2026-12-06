# Native Windows MXC feasibility gate

This is a disposable diagnostic, not a new Lyra sandbox engine. It uses the SDK revision referenced by Codex (`c66201839d63cae2239db5e92f1f1d6076cf5181`), with default features disabled and explicit ProcessContainer/PSEC selection. The SDK and its transitive dependencies are not added to Lyra's workspace or release. The standalone experiment resolves its own lockfile; pin and audit all release dependencies if adopting it.

## Run on your own Windows machine without Rust

Download the architecture-specific `lyra-mxc-probe-x64` or `lyra-mxc-probe-arm64` artifact from the [MXC feasibility workflow](https://github.com/nevrozza/lyra-ai/actions/workflows/mxc-probe.yml) run for the reviewed commit. Extract the archive, open a regular non-administrator PowerShell in that directory, and check the executable hash against `SHA256.txt`:

```powershell
Get-FileHash .\lyra-mxc-probe.exe -Algorithm SHA256
.\lyra-mxc-probe.exe
$LASTEXITCODE
```

Exit 0 with `PSEC_PROBE_PASSED` confirms the disposable checks ran. Exit 78 means unsupported; any other nonzero result means the gate failed. Share the output and Windows build number (`winver`), not personal files or credentials. The artifact includes the resolved Cargo.lock for reproducibility. It is an unsigned development diagnostic, not an installer or production release. The pinned MXC SDK emits required Windows telemetry events; do not describe the SDK as telemetry-free. See the [pinned SDK documentation](https://github.com/microsoft/mxc/blob/c66201839d63cae2239db5e92f1f1d6076cf5181/src/mxc-sdk/README.md). No elevation or machine security settings changes should be required.

## Build from source

Run on a supported, updated Windows host:

```powershell
cargo +stable run --manifest-path tools/mxc-probe/Cargo.toml
```

Exit 78 means native PSEC unavailable, not a passed runtime test. A nonzero policy/launch/test failure must not be bypassed. The workflow distinguishes an unsupported runner from real native execution; CI tries both the x64 Windows runner and Windows 11 ARM64 runner. Dispatch with `require_native=true` to require actual PSEC execution on the Windows 11 ARM64 runner; x64 compilation-only remains explicitly identified. An ARM64 pass does not certify x64 behavior.

The probe creates only temporary fixture directories. It checks CMD and PowerShell, direct multi-root file/directory changes, read-only access, external sentinel denial, denied host loopback, and unchanged sampled existing DACLs. No commands or directories are accepted from users/models. No fallback, ACL mutation, installation, services, copy or sync. The probe grants read access to SystemRoot and write access to two roots plus scratch; clipboard/input injection and network are denied.

Before enabling Work: demonstrate native execution on supported Windows; audit SDK telemetry, filesystem/UI policy (including registry, reparse points, hardlinks, credentials, devices and aliases), root immovability, process-tree cancellation and crash cleanup, simultaneous sessions and toolchain access. A small successful probe is not a production security boundary. Do not add a custom ACL transaction or automatically select a different backend if the gate fails.
