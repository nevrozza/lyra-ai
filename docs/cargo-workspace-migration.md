# Cargo workspace migration

Stage 1 extracts the paired transport and role-separated private credential stores into
`lyra-protocol`. The existing root application remains a workspace member and
the default member; both existing binary names and build output locations stay
unchanged. Its module re-exports are transitional, not a second implementation.

The protocol crate owns bounded RPC, TLS authentication, pairing, credentials
and connection lifecycle. It has no dependency on the application or its App,
workspace permissions, Pi, providers, or project persistence. The endpoint
validator is exposed for the compute listener without changing its rule.
Wire versions, JSON formats, storage locations and access checks stay unchanged.

Stage 2 extracts `lyra-workspace`, an independent crate for pinned filesystem
roots, guarded mutations and file versions, path normalization, native sandbox
preparation, bounded process supervision and atomic JSON persistence. The
ordinary agent supplies its existing skill resource resolver and data root.
The paired filesystem implementation and its authorization checks are preserved;
the client does not receive additional RPC operations. Tests of shared primitives
move with them, while the tests involving agent scheduling and skill selection
remain in the agent. Existing paths and on-disk formats are unchanged.

Stage 3 separates the standalone `lyra-client` package. Both executables
depend only on the two shared crates; the client no longer links the
agent's inference, queue, benchmark, or application modules.

- `lyra-protocol` contains static MCP metadata, schema, allowlist, embedded
  orchestrator guide, manifest validation, shared workspace frame limits,
  and the loopback owner HTTP guard/assets. Compute-side dispatch and
  project binding remain in the agent.
- `lyra-client` owns registration, access-generation and approval state,
  project identity checks and guarded workspace execution. The compute
  agent owns remote handles and cannot execute client workspace operations
  locally. The ordinary local mode keeps its existing APIs.
- The data-directory rules are shared so project exclusion and each
  executable's startup still resolve the same existing directories.
- Shell and Windows client launchers and the macOS bundle build select
  `-p lyra-client` explicitly. Target output and bundle binary names
  are unchanged. The source updater validates the new package layout.

The remaining structural step is moving the root agent into
`crates/lyra-agent`, followed by path cleanup, dependency review and
static audit. Keep one root Cargo.lock; do not remove --locked.
No build/test result is implied by these source-only changes.

Stage 2 lockfile resolution succeeded in GitHub Actions run 46772481917.
The temporary workflow was removed. No builds or tests were run.

Stage 3 lockfile resolution succeeded in GitHub Actions run 46775471783.
The temporary workflow was removed. No builds or tests were run.
