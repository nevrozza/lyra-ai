# Generation architecture (incremental)

Generation is an inline widget inside a project chat, not a separate top-level page.
The widget is a generic renderer, not a hardcoded image/3D/video UI.
The provider-neutral versioned catalog in `lyra-protocol::generation` is the
first step. See [example catalog](../crates/lyra-protocol/fixtures/generation-catalog.json).
It is a test fixture, **not** an advertisement of installed capabilities.

## Sources and forms

- Client owns the source selector in the generation widget header. Select an authenticated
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

## Inline chat widgets

- A manual widget is inserted from the chat composer (generation action). An
  orchestrator can also propose a structured generation form or start a job
  with the same validated operation API and existing project permissions.
- The Client creates stable widget IDs and binds them to the owning chat,
  project, source, operation and revision. A model's ordinary text is never
  interpreted as executable UI. The catalog is loaded from the chosen source.
- Editable drafts and submitted jobs are separate. Editing or retrying creates
  a new attempt; the previous result and its provenance remain visible.
  Source changes cannot retarget an already submitted job.
- Render progress, cancellation, previews, errors and approved project-save
  actions inside the message timeline. Collapse old cards and restore persisted
  job state on reconnect; never automatically resubmit an unknown job.
- Persist source/operation identity, submitted input snapshot, artifact handles,
  and job ID; avoid storing API secrets or duplicating binary assets in chat.
  The same shared job manager is used by chat UI and MCP. A widget is not an
  execution grant.

## Native Lyra pipelines

A ComfyUI graph executes one provider operation. A Lyra pipeline orchestrates
operations from different sources, including external APIs, and human decisions.
The Client owns the pipeline state, chat/project identity, staged artifacts,
and approved source bindings. Compute retains physical resource admission;
the user never has to switch the active chat model to change generators.

The versioned JSON plan in `lyra-protocol::generation_pipeline` supports
topologically ordered steps, explicit dependencies, artifact bindings, generation
operations pinned to source/operation/revision, human selection and review.
Independent ready steps may run concurrently subject to resource admission.
The in-memory transition engine rejects premature execution, invalid selection,
stale completions and retry while an affected job is running. It does not
dispatch jobs, authorize user actions, persist state or transfer files yet.
The fixture is illustrative: requesting five concepts in prose is not a
guaranteed batch size. A real operation must declare and implement batch count.
Likewise multi-view inputs require a catalog that supports them; validation
must reject incompatible inputs rather than silently discard images.

The next runner layer must persist run IDs, attempt snapshots and job references,
associate callbacks with run/attempt/source, stage verified artifacts centrally,
upload them only to the authorized destination, and resume without re-submitting
unknown jobs. Explicit review feedback blocks descendants; keep prior results
and feedback in history and create a validated plan revision for changed
parameters before re-running the affected branch. Review and selection are
structured chat actions, not executable model text. Manual prompts and
orchestrator proposals use the same validated plan. A separate node editor is
optional; JSON definitions can be imported and reused without a graphical editor.

### External edits and agent intervention

- A plan can declare an `edit` checkpoint after an operation, or the user can
  intervene at any completed generation/edit step without changing the plan.
  Selection and approval gates retain their own semantics.
- Start an intervention with a unique attempt and the current immutable artifact
  IDs. Only one intervention is active per run initially. Wait for in-flight
  descendants before taking the lease. Block all dependent work, including
  indirect dependencies; unrelated branches remain runnable.
- The future Client runner opens a separate writable working copy in an
  owner-selected external editor or delegates to an agent under the existing
  MCP/file/terminal permissions. Never edit staged originals in place. Import
  and validate the saved files as new immutable artifact IDs, including type,
  content, project ownership and destination compatibility. A Blender project
  may be retained as an editable source, while the actual downstream input may
  require an exported GLB/FBX or other declared format.
- Only a trusted Client action may accept a staged replacement. Do not treat
  a model's text or a file watcher event as approval. A planned checkpoint may
  pass through unchanged. Cancelling leaves the original and dependent results
  intact. Accepting a replacement keeps the producing step complete and
  invalidates only descendants; their previous successful versions are retained.
- Result history records generation, choice, approval, user/agent edit,
  pass-through and explicit restore. Restore is a new revision of a result,
  not deletion or mutation of old artifacts. A stale edit callback is rejected.
  The transition engine bounds history; persistence and immutable file storage
  still belong to the runner.

This does not require a Blender-specific pipeline action. The same checkpoint
can use any approved editor or agent. Runtime integration, actual file import/
export, durable state, and editor launch are not implemented by this contract.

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
5. Generic inline chat widget and source selector; persistent job cards and preview by result type.
   Add a native pipeline runner and human gate cards over the shared job API.
6. MCP tools using the same operations, validation, permissions and queue.
7. Project folder roles with import/export and owner UI.
8. Add image, mesh, rigging and animation workflows only after end-to-end testing.

The catalog and local ComfyUI transport are now implemented as library building
blocks. The transport supports local health, node inventory, approved graph
submission, queue/history state, pending cancellation and saved image retrieval.
Compute now has an owner-only managed process service and System panel. The
owner selects an installed Python executable and ComfyUI directory (main.py).
The process starts on an OS-selected loopback port, without a browser, logs
to the Compute logs directory, and is stopped only through its owned child
handle. Starting/stopping/configuring uses the existing idle inference admission
guard; API health is distinguished from process startup. This is not memory
arbitration: no generation submission route, automatic switching, installation,
autostart, running interruption or workflow execution is wired yet. External
ComfyUI instances are not adopted or killed. Custom nodes are owner-trusted
Python code; the managed process is not a security sandbox.
The inline chat widget is still a design requirement, not yet UI.
