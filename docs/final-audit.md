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

## Lockfile resolution

The pre-workspace revision was missing rcgen, ring and tokio-rustls from
Cargo.lock. The protocol extraction updates the root workspace lockfile
using actual Cargo dependency resolution (temporary GitHub Actions run
46771622271, successful). The workflow was removed after resolution.
The Windows launcher's `--locked` requirement stays unchanged.

No application builds or tests were run. The temporary dependency-resolution workflow is not part of the final tree. Repository-wide code
search was unavailable; inspection of known modules and call sites is not
proof that every source file is free of defects.

## Workspace relocation

The root is now a virtual Cargo workspace. Both executables retain their names and shared target layout. The agent's Windows icon resource, embedded web/default assets, Pi scripts and internal executable re-entry retain their existing purpose. Launcher and updater package selection is explicit. Platform build and runtime behavior still require manual verification.

## Final Cargo workspace migration review

- Four explicit packages, no dependency from either executable to the other.
  The shared crates do not depend on either executable. The client retains
  only owner-side registration, workspace access, approval, guarded execution,
  local MCP and the outbound paired connection; compute dispatch, inference,
  project history and queue ownership stay in the agent.
- Direct imports replace temporary re-exports. The agent-only skill resolver
  remains an adapter; it cannot be selected by a paired workspace RPC.
  Native remote commands still require the local owner's single-use approval,
  workspace identity and generation checks, cancellation and OS confinement.
  No client persistent output roots or unrestricted shell are advertised.
  Compatibility handling of an advertised build capability remains on the
  compute side; it grants no additional capability in the current client.
- The Rust source tree was enumerated directly and checked for old import
  paths and removed direct dependencies. All 69 inspected compile-time
  resource/fixture include targets exist. The workspace root contains no
  old src directory, and launcher package selection and target paths were
  checked against the new layout. No persistent GitHub Actions workflow
  remains. Existing wire versions and user storage formats were retained.
- Cargo generated the lockfile and checked locked metadata in temporary
  run 46779038083 (success); the workflow was then deleted. The agent no
  longer directly depends on ring or ICU normalization; both remain in
  their owning shared crates.

This completes the source-level migration audit, not a compilation,
platform sandbox validation, dependency security scan or end-to-end test.
The earlier manual verification table and residual security limitations
still apply. In particular verify Windows tray/compute startup, the
macOS bundle and updater, existing data, pairing and revocation,
read-only review, owner command approval, and task cancellation on real
platforms. No builds or tests were run at the owner's request.
