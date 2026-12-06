# Native Windows MXC feasibility gate

This is a disposable diagnostic, not a new Lyra sandbox engine. It uses the SDK revision referenced by Codex (`c66201839d63cae2239db5e92f1f1d6076cf5181`), with default features disabled and explicit ProcessContainer/PSEC selection. The SDK and its transitive dependencies are not added to Lyra's workspace or release. The standalone experiment resolves its own lockfile; pin and audit all release dependencies if adopting it.

Run on a supported, updated Windows host:

```powershell
cargo +stable run --manifest-path tools/mxc-probe/Cargo.toml
```

Exit 78 means native PSEC unavailable, not a passed runtime test. A nonzero policy/launch/test failure must not be bypassed. The workflow distinguishes an unsupported runner from real native execution; dispatch with require_native=true to make unsupported a hard failure.

The probe creates only temporary fixture directories. It checks CMD and PowerShell, direct multi-root file/directory changes, read-only access, external sentinel denial, denied host loopback, and unchanged sampled existing DACLs. No commands or directories are accepted from users/models. No fallback, ACL mutation, installation, services, copy or sync. The probe grants read access to SystemRoot and write access to two roots plus scratch; clipboard/input injection and network are denied.

Before enabling Work: demonstrate native execution on supported Windows; audit SDK telemetry, filesystem/UI policy (including registry, reparse points, hardlinks, credentials, devices and aliases), root immovability, process-tree cancellation and crash cleanup, simultaneous sessions and toolchain access. A small successful probe is not a production security boundary. Do not add a custom ACL transaction or automatically select a different backend if the gate fails.
