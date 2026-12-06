# Native Windows MXC feasibility gate

This is a disposable diagnostic, not a new Lyra sandbox engine. It uses the SDK revision referenced by Codex (`c66201839d63cae2239db5e92f1f1d6076cf5181`), with default features disabled and explicit ProcessContainer/PSEC selection. The SDK and its transitive dependencies are not added to Lyra's workspace or release. The standalone experiment resolves its own lockfile; pin and audit all release dependencies if adopting it.

Run on a supported, updated Windows host:

```powershell
cargo +stable run --manifest-path tools/mxc-probe/Cargo.toml
```

Exit 78 means native PSEC unavailable, not a passed runtime test. A nonzero policy/launch/test failure must not be bypassed. The workflow distinguishes an unsupported runner from real native execution; dispatch with require_native=true to make unsupported a hard failure.

The probe creates only temporary fixture directories. It checks CMD and PowerShell, direct multi-root file/directory changes, read-only access, external sentinel denial, denied host loopback, and unchanged sampled existing DACLs. No commands or directories are accepted from users/models. No fallback, ACL mutation, installation, services, copy or sync. The probe grants read access to SystemRoot and write access to two roots plus scratch; clipboard/input injection and network are denied.

Before enabling Work: demonstrate native execution on supported Windows; audit SDK telemetry, filesystem/UI policy (including registry, reparse points, hardlinks, credentials, devices and aliases), root immovability, process-tree cancellation and crash cleanup, simultaneous sessions and toolchain access. A small successful probe is not a production security boundary. Do not add a custom ACL transaction or automatically select a different backend if the gate fails.

## Candidate host launcher

The second binary, `lyra-mxc-runner.exe`, uses the exact same policy builder and the native SDK's inherited-stdio mode. It is not a standalone user-facing shell. The trusted Client supplies a bounded JSON launch specification via `LYRA_MXC_REQUEST`, starts it with redirected stdio, assigns the launcher to its kill-on-close Job Object, and writes exactly one startup byte (0x4c). The launcher reads that byte without buffering subsequent workload stdin. Missing or invalid gate, malformed request or incompatible PSEC policy fails without launching the requested command. The spec is not inherited by the workload. `--probe` checks native availability (exit 78 if unavailable). The current stage does not integrate this candidate with Work or automatically install it. Verify the SDK's job inheritance, descendant cancellation, crash behavior and actual filesystem boundary before enabling it in production. Networking remains denied by default. An explicit internet=true request selects filtered IPv4 TCP/UDP egress; the native route table is refreshed before launch, special/private/explicit host routes are blocked, and inbound/host loopback remain denied. --probe-internet checks whether the SDK accepts the policy shape, not whether the host actually enforces it. LAN and port publication remain unavailable because PSEC couples private ingress and egress. Toolchain discovery and caching are intentionally not implemented yet.
