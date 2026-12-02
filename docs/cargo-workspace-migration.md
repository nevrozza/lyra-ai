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

Stage 4 relocates the agent into `crates/lyra-agent`. The root manifest
is virtual and all four packages are explicit workspace members.
The agent remains the default member; binary names and root target
paths are unchanged. Windows tray and compute startup select
`-p lyra-agent` explicitly. Windows archive validation accepts both
the current workspace and existing pre-workspace fallback archives.
The Windows resource build script and RC file travel with the agent;
the common icon, web assets, defaults and settings remain at the root.
Compile-time includes use the agent manifest directory for these
root assets; internal Pi scripts and embedded benchmark fixtures
remain adjacent to their Rust modules. Existing JS source-reference
tests and IDE source roots are updated.

Stage 5 removes transitional agent storage, sandbox, remote filesystem and
owner HTTP modules and the self-crate alias. Callers import the actual
shared libraries. The agent's skill-resource adapter stays because it owns
local skill selection and the agent's integration tests. Remove unused
agent-level ring, ICU normalizer and Windows cryptography feature declarations;
the corresponding shared crates retain the required dependencies. Shared
implementation-only operations no longer need public visibility. The client
always requires one-shot owner approval of native commands; its unused
legacy automatic approval branch is removed without changing the existing
mailbox format or the `ask` capability. Existing tests are retained, with
the command-supervision test moved to the crate it exercises.

The structural migration and static cleanup are complete. Keep one root
Cargo.lock and --locked. Platform compilation and manual end-to-end
verification remain necessary. No build/test result is implied.

Stage 2 lockfile resolution succeeded in GitHub Actions run 46772481917.
The temporary workflow was removed. No builds or tests were run.

Stage 3 lockfile resolution succeeded in GitHub Actions run 46775471783.
The temporary workflow was removed. No builds or tests were run.

Stage 4 lockfile resolution and locked Cargo metadata succeeded in GitHub
Actions run 46778344032. Cargo.lock was unchanged by regeneration.
The temporary workflow was removed. All 80 original source-tree files
were relocated (74 have identical blobs); all 62 inspected compile-time
include targets exist at their new resolved paths. No builds or tests
were run.

Stage 5 lockfile resolution succeeded in GitHub Actions run 46779038083.
The temporary workflow was removed. See final-audit.md for verification limits.
