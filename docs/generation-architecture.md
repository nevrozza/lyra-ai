# Generation architecture (incremental)

The generation tab is a generic renderer, not a hardcoded image/3D/video UI.
The provider-neutral versioned catalog in `lyra-protocol::generation` is the
first step. See [example catalog](../crates/lyra-protocol/fixtures/generation-catalog.json).
It is a test fixture, **not** an advertisement of installed capabilities.

## Sources and forms

- Client owns the source selector in the generation header. Select an authenticated
  Compute node or an explicitly configured external API profile.
- Compute advertises only validated, runnable operations from its configured
  adapters/workflows. External profiles can import an owner-reviewed JSON descriptor
  with the same presentation contract. The Client must not merge identities or
  reuse operation IDs across sources without the source scope.
- Each source returns tabs, operations, revisions, controls and output MIME types.
  Render these dynamically; unknown versions/controls must fail clearly rather
  than execute fallback behavior. Empty catalogs are valid.
- A submission binds source ID, operation ID, revision and validated input values.
  A stale revision must be rejected and the catalog refreshed. Advanced fields
  collapse by default. Both UI and MCP consume the same catalog.
- Descriptors are data, not JavaScript, URLs, shell commands or filesystem grants.
  External API request mapping is separate from the form schema and subject to
  owner approval, an explicit API base, restricted routes/methods, and secret
  storage. Never execute arbitrary generated mappings automatically. Uploads
  use admitted opaque asset references, not local paths or remote URLs.

## Project context

Reuse the existing project registry and authorized roots. Do not invent a
second art knowledge base. Add optional owner-selected folder roles:
Documentation and Art generation. They can point at existing project directories.
Resolve them against pinned authorized roots; roles are advisory context and
never expand file/terminal permissions. Preserve relative references in portable
settings and require re-selection for missing roots on import. Do not move or
copy existing project files. Use the existing file tools to read selected
documentation and style references; treat their content as untrusted data.
Generated artifacts are staged until an authorized project write is requested.

## Implementation order

1. Shared validated catalog (this change).
2. Compute adapter, local ComfyUI lifecycle and verified workflow registration.
3. Shared LLM/generation resource admission, cancellation, progress and artifact handling.
4. Authenticated catalog and job RPC; equivalent owner-configured external API adapter.
5. Generic Client renderer and source selector; history and preview by result type.
6. MCP tools using the same operations, validation, permissions and queue.
7. Project folder roles with import/export and owner UI.
8. Add image, mesh, rigging and animation workflows only after end-to-end testing.

This first change does not install ComfyUI, expose RPC, execute jobs or add UI.
