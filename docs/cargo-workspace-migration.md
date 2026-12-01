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

Further stages should separate shared filesystem tools, sandbox and MCP
metadata before moving the standalone client. Current coupling includes:

- node.rs combines compute-side handles with client workspace execution.
- write_scope.rs uses local skill lookup and remote filesystem primitives.
- sandbox.rs and node access/approval read application data paths.
- paired-client/http.rs uses MCP metadata, guide and instructions from the server.
- remote_workspaces.rs combines manifest validation with compute project bindings.

Prefer moving existing implementations and passing explicit owner data roots;
do not duplicate or weaken authorization. Keep one root Cargo.lock. Before
merging the migration, resolve it with actual Cargo; do not remove --locked.
No build/test result is implied by this source-only migration.
