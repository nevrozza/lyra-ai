# Post-SSH retirement: static audit

Scope: the paired network and workspace boundaries, local owner UI/MCP,
protected worker preparation, task admission and scheduling, provider lifecycle,
Windows launcher/runtime management, and macOS updater. This is a source review
of the affected paths, not a complete dependency or platform security audit.

## Changes in this review

- Pairing offers, saved peers, relocation and the compute listener now share
  the same explicit private IPv4/loopback endpoint rule.
- Uncertain client supervisor cleanup revokes the persistent workspace grant
  as well as preventing a new supervisor in the current process. If storage
  fails, the UI reports that failure; repair/block access before restarting.
- Runtime installation retains the owner setup lock through the operation
  even if the HTTP caller disconnects, matching removal's ownership rule.
- The macOS updater remains guarded while presenting its completion dialog.
  This prevents a second update from being started during a modal event loop.

## Reviewed boundaries and outstanding verification

| Area | Source review | Manual verification still required |
| --- | --- | --- |
| TLS and RPC | Certificate pin, device token, role-specific requests, bounded frames/slots, closure on uncertain calls | Initial pairing, revoked credential, wrong certificate, reconnect, incompatible binaries |
| Workspace | Pinned roots, generation gate, guarded file access and local native approval | Root replacement, symlink/hardlink, traversal, review mutation, cancellation, native sandbox |
| MCP and queue | Compute tool allowlist, authorized project IDs, serial remote task admission, independent manifest slot | Actual registration and Codex calls, queue review/fix, cancellation, reconnect during work |
| Resource/provider control | Shared admission lock; fixed engine actions and owner grant | Both engines, actual VRAM/context, busy rejection, sleep/reconnect |
| Ordinary local mode | Loopback dashboard/MCP; read-only private-LAN telemetry | Dashboard/launcher startup and existing project workflows |
| macOS | Owner-approved exact GitHub source update, staging and old bundle replacement | DMG, menu bar, window closure, failed build, graceful restart, cleanup |

Important residual risks: platform sandbox enforcement is unverified;
Windows workspace mutations remain path-based, and independent local writers
can race Unix checks. Trusted build/runtime dependencies and the GitHub main
branch are part of the trust boundary. Disconnect cleanup deliberately fails
closed on a deadline rather than guaranteeing a reconnect in every case.
Native checks cannot persist build outputs. Old SSH credentials and OS settings
must be revoked separately if previously configured.

## First-run blocker

Cargo.toml includes rcgen, ring and tokio-rustls, but the committed Cargo.lock
does not yet contain them. The ordinary Windows launcher explicitly uses
`cargo build --release --locked` and will fail until the lockfile is updated.
Do not remove --locked as an automatic workaround. On a trusted checkout
with Cargo installed, run `cargo generate-lockfile`, review the diff,
and commit the resulting Cargo.lock before distributing this revision.
This is dependency resolution, not a build or test. No generated lockfile
is supplied here because Cargo is unavailable in the review environment.

No builds, tests or CI workflows were run or added. Repository-wide code
search was unavailable; inspection of known modules and call sites is not
proof that every source file is free of defects.
