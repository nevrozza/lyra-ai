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

Remaining coupling before the standalone client can become an independent package:

- node.rs combines compute-side handles with client workspace execution.
- node access/approval and root validation still use application data paths.
- the ordinary local shell helper is shared code, not a paired RPC operation.
- paired-client/http.rs uses MCP metadata, guide and instructions from the server.
- remote_workspaces.rs combines manifest validation with compute project bindings.

Prefer moving existing implementations and passing explicit owner data roots;
do not duplicate or weaken authorization. Keep one root Cargo.lock. Before
merging the migration, resolve it with actual Cargo; do not remove --locked.
No build/test result is implied by this source-only migration.

Stage 2 lockfile resolution succeeded in GitHub Actions run 46772481917.
The temporary workflow was removed. No builds or tests were run.
