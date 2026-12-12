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

## Registered ComfyUI operations

The local Compute owner registers a JSON descriptor containing tab identity,
generic operation schema, an API-format graph and explicit field-to-node
input bindings. See [example descriptor](../crates/lyra-agent/fixtures/comfyui-workflow.json);
the example checkpoint name must be replaced with an installed model.
Registration requires a running configured ComfyUI for node/option inventory
checks and explicit local owner approval. The operation revision is a SHA-256
digest of its definition; replace/remove uses the previous exact revision.
Registry changes are atomic and serialized with physical admission.

The registered catalog is a configured inventory, not a live health guarantee.
It is readable while the engine is stopped, and a fresh executor rechecks
node/model inventory before submission. The first adapter supports PNG output
and a reviewed set of scalar inputs to standard nodes (prompt, size, batch,
seed, sampler settings and checkpoint choices). Arbitrary paths, graph links,
custom-node inputs and asset upload bindings cannot be changed by remote
callers. Owner-approved fixed graph content is trusted; node code is not
sandboxed. This does not claim complete graph semantic validation: ComfyUI
performs its own validation at submit time.

The internal executor now takes operation ID, revision and input values, not
raw graphs. It resolves the registry again after admission and rejects a
removed or replaced revision. The local System panel imports or removes
descriptors; no paired submission/catalog RPC or chat widget is wired yet.

## Client-supplied workflow policy v1

The authenticated paired link now supports generation capability inspection
and validation requests, scoped to the existing epoch project grants.
Capabilities contain the registered operation catalog and last-observed
sanitized node/model metadata (not raw object_info or executable owner
graphs). The owner can refresh while the local engine is running; metadata
is in memory, cleared on configuration change, and not a live availability
guarantee. Known loader choices expose relative SafeTensors model IDs; not
all installed formats or custom-node loaders are covered.

Client graphs are not registered automatically. The first policy accepts a
single bounded standard checkpoint text-to-PNG DAG, checks exact node/input
allowlists, typed links, cycles, reachability, model/option membership,
dimensions, batch and step budgets; it strips metadata and owns output
names. Validation returns a normalized graph and content digest, not a
permission token. The internal execution entry point checks the digest and
inventory again under admission, starts a separate ComfyUI process with
custom and API nodes disabled, and revalidates against that process's live
inventory before submit. Unsupported graphs fail closed, not silently
converted or installed. The owner-registered path remains separate.

This is defense in depth, NOT a filesystem/network sandbox. Local Python,
ComfyUI and model files must be trusted; arbitrary external code or model
downloads are not accepted. The CLI flags disable node loading, not all OS
network access. Paired execution RPC now wires the two paths together; Client-side chat coordination and UI are still pending. No real GPU compatibility test is claimed.

## Paired generation jobs

The paired link advertises generation_jobs support and reports whether the
local owner enabled paired generation in ComfyUI settings (off by default).
Start is gated by this opt-in and the existing epoch project grant; the
owner's setting is rechecked after waiting for physical admission.
The Client must create the chat widget/run receipt before issuing Start.
Compute validates project/chat/job identities as opaque tokens; it does not
own or verify the actual Client chat database.

Start takes a registered operation/revision/values or the validated client
graph/revision. Status, Cancel, Read and Release require the exact matching
project/chat/job in the same authenticated epoch. Duplicate accepted job
IDs cannot dispatch again in that epoch. Cancel is a request until the real
runtime terminal outcome; disconnect requests cancellation and drains the
worker before the epoch ends. Completed output is retained only until
release or disconnect. At most one job per epoch and two globally retained
jobs (64 MiB image bytes each) bound memory; release is required before
starting another job in that epoch. No durable host result recovery yet.

Read returns base64 chunks of up to 256 KiB raw bytes by artifact index and
aligned offset, with a manifest containing byte size and SHA-256. The Client
must reconstruct, verify and atomically stage immutable files before
releasing the host job; no arbitrary filesystem path is accepted. A lost
connection means the original receipt is uncertain, not permission to
resubmit. The next layer is the Client coordinator, durable artifact store,
and chat UI. This is a host RPC implementation, not a usable chat widget.

## Client generation receipts

The Client owns a bounded durable receipt store associated with existing
project/chat IDs. Its owner-authenticated local routes inspect capabilities,
validate a graph, start a receipt, list chat receipts, cancel, and read
images by exact receipt membership. Start checks an active conversation and
the authorized pinned Compute handle; the receipt is atomically saved before
any remote Start. Duplicate local job IDs cannot replay. Receipt phase
changes are persisted; restarting with an active receipt marks it uncertain
rather than dispatching again. The worker outlives the initiating HTTP call.

Results are fetched in aligned chunks, checked against exact size and
SHA-256, and saved using the existing project-private content-addressed image
store. Receipt references are committed before remote Release, and startup
media cleanup marks them. A failed transfer closes the pinned epoch and
leaves an uncertain receipt; it does not retry the job. Cancellation requests
wait for a terminal host result; disconnect never proves cancellation.
Archiving checks active generation and archived-history deletion removes
receipt references. No project asset paths are implicitly writable.

The first Client coordinator is owner-only and supports existing project
conversations, not standalone orchestrator chats. It exposes the backend for
the future inline widget but does not add a visible chat card, MCP calls,
pipeline dispatch, cross-epoch resume, reference uploads or settings/history
archive export for these new receipts. Local storage is bounded to 512
receipts and 16 MiB metadata in addition to existing media quotas. Actual
GPU integration remains untested.

## First Client widget

Project conversations show manual generation drafts opened from the composer
and saved cards in the message viewport. Receipts store the preceding turn
sequence as a placement anchor. Sources use authorized Compute nodes,
independent of installed text models. Registered operations render fields
and advanced options from the catalog. API-format JSON may be imported,
validated and submitted as the normalized graph. Source and operation
revision are pinned for a submission. Retrying an uncertain Start uses the
same ID while the draft remains open. Cards show indeterminate progress,
cancellation, parameters and paginated original image previews.

The UI exposes Manual only. Orchestrator/Lyra control, native pipeline
widgets, automatic workflow creation and agent tool integration remain
future work. Reference inputs, external APIs, standalone orchestrator chats
and cross-epoch recovery are not implemented. Generation cards are separate
receipts anchored between text turns, not LLM messages.

## Orchestrator generation tools

External authenticated Lyra MCP and the built-in project-scoped orchestrator
can discover capabilities, validate client graphs, start, list, inspect,
wait for and request cancellation of generation jobs. They call the same
Client coordinator used by the manual widget, with project grants and
Compute owner opt-in unchanged. A persisted receipt records Manual or
Orchestrator provenance; an orchestrator cannot cancel a manual job or
reuse its job identity. The owner can cancel either. Wait does not replay
a job and returns its current state at timeout. Status/list omit raw
graphs, prompts and pixels. The card appears in the targeted project chat,
not a separate generation tab or standalone orchestrator conversation.

This is single-operation orchestration. Editable agent-owned draft widgets,
Lyra worker control, native
pipeline dispatch, persistent workflow library and reference uploads remain
future work. No new permission grants or direct project writes are implied.

## Generated image feedback

Successful generation receipts are an additional exact image source for
the existing Vision transport. A saved manifest must belong to the given
project/chat/job and the receipt must be succeeded. Existing project access,
active-chat and attachment limits apply. Worker delegation accepts
image_refs with job_id instead of message_id; mixed sources within a
bounded list are supported. Originals are reused from the private media
store, not recopied into base64 task prompts. Worker quality requests keep
their existing behavior.

The built-in Vision orchestrator accepts source.job_id in
read_orchestrator_image and schedules pixels for one subsequent inference
round using the existing preview/high/original/region helper. The external
MCP generation_read_image tool returns a real bounded image content block
and delivery metadata; external host support is not guaranteed. The
built-in orchestrator deliberately does not advertise that raw-image MCP
tool, so pixels do not enter its persisted tool transcript. No generated
reference uploads to ComfyUI, automatic review loop, or native pipeline
runner are introduced in this change.

## Editable generation drafts

A draft is a durable chat receipt with a stable identity, definition and
monotonic draft revision; it does not dispatch. Manual and orchestrator
controllers can edit and launch only their own exact draft revision.
The local owner alone can switch controller or discard a draft. Switching
increments the revision, so old agent calls cannot launch after takeover
or handback. Discard retains a cancelled tombstone. A start freezes the
definition in the existing receipt and uses the same generation worker.
All execution checks remain in place. Direct starts cannot consume drafts.

The inline card provides owner takeover, handback, editing and start.
The manual form can save a draft instead of running it. The orchestrator
uses the four generation_draft MCP calls. No automatic third-party worker
routing is added: Lyra mode needs the native pipeline runner. Active jobs
remain immutable; use cancel and create a new job rather than editing
running provider inputs. This is single-operation draft control, not the
native pipeline live-edit UI. No automatic agent notification on handback.

## First native pipeline runner

Client persists a pipeline record and a bounded journal of validated kernel
transitions in the same store as generation receipts. Replaying the journal
reconstructs the existing Run state; registration does not dispatch. Each
Generate step resolves an explicit source alias to an authorized Compute,
reads its current catalog and normalizes literal inputs using Run::begin.
The journal Begin and child generation receipt are committed atomically
before remote execution. The child is an ordinary visible generation card;
subsequent listing reconciles only that receipt, never resubmits it. Unknown
outcomes become blocked failures. Restarted active children are uncertain.
Output identities are content hashes from successful child receipts.
Selection/review use the kernel's manual gates and verified result members.

The initial runner advances one ready Generate at a time through the owner
UI or the orchestrator's pipeline_create/list/advance MCP tools. Manual
gates and pause/resume remain owner-only; pause stops new dispatch, not an
already running child. Cancel that child in its normal generation card.
An inline pipeline card shows step states, selection previews and review.
A JSON import accepts {plan, sources}; sources maps plan aliases to exact
node IDs; see [example run descriptor](../crates/lyra-client/fixtures/native-pipeline-run.json), replacing the illustrative revision and node ID with actual values. Automatic decisions,
Agent/Edit dispatch, asset inputs, external editor integration or permanent
template library yet. Archive history deletion removes both run records and
child receipts. Local build/browser/GPU tests remain outstanding.

## Owner-armed auto advance and plan revisions

A Client supervisor advances one ready generation per tick, using the
same catalog/admission checks and atomic child receipt transition. The
owner explicitly enables automatic progression per run; existing runs
default off. It stops at ready manual gates, pauses, failures, cancellations,
or source/admission errors. A rejected review turns auto off. On Client
restart auto authorization is cleared; uncertain jobs are never resubmitted.
No UI polling is required to drive execution.

On pause, the owner can explicitly retry a completed/failed/cancelled or
rejected step or revise a generation action. The journal replays the
kernel's retry/revise transitions, which invalidate only the affected
descendants, preserve previous result versions and keep every child
receipt/image in chat history. Source aliases remain pinned; only
registered generation with literal inputs is accepted. Revision checks
prevent stale writes; executing affected steps must finish or be cancelled
first. The first editing UI modifies existing literal fields, not DAG
topology. Automatic worker decisions, asset bindings and editor dispatch
remain pending.

## Orchestrator decision gates

Select/Review are manual by default, even if a plan proposes automatic
modes. The local owner explicitly delegates individual pending gates
to the orchestrator role. A journaled claim snapshots candidate artifacts
and the kernel's monotonic decision attempt. MCP begin/submit/cancel are
scoped to the run/project/chat and require exact revision and attempt
where applicable. The existing kernel validates membership, selection
bounds, typed review and controller. The owner may take over at any
time; pause, retry/revision, mode change and Client restart revoke
affected pending tickets. Successful automated results expose decision
provenance. Rejection disarms automatic progression. The scheduler waits
at ready or claimed gates, never supplies its own decision.

The external authenticated MCP role and built-in project-scoped
orchestrator share this role-level policy; there is no separate per-agent
principal binding yet. The orchestrator must explicitly claim, inspect
actual candidate pixels through existing image tools, and submit. No automatic wakeup of Codex is implemented here.
Plan proposals remain inert; the owner may now enable Lyra mode. Manual takeovers remain
available even when a claim is pending.

## Lyra automatic Vision gates

The owner can assign Lyra mode per pending Select/Review and arm auto
advance. The Client supervisor chooses a currently authorized model from
the exact owner-enabled Vision list, preferring local Compute over API
and verified WebUI models. A busy eligible local model does not trigger
cloud fallback; absent eligible local models, authorized external
providers may receive the candidate images. Selection within the preferred
class is deterministic, not a quality benchmark. The chosen node/model is
recorded in the decision journal and shown in the card.

The isolated inference receives bounded preview pixels (all candidates,
at most 16, shared inline byte budget) and the pipeline/step labels.
It receives no tools, project files or agent history. Compute uses its
negotiated inference plan and pinned link; API/WebUI use the existing
reservations. Strict completed JSON is parsed as a typed gate decision,
then checked by the kernel against the exact current revision, attempt
and candidate set. Errors disarm auto advance; no random selection,
fallback approval or automatic retry. Takeover, pause, permission changes,
restart and timeout revoke or stop the inference and prevent late apply.
The supervisor currently handles one Lyra gate at a time; a provider
may take time to confirm stop. Actual Vision quality/compatibility still
needs runtime testing. No Agent/Edit stage dispatch or auto wakeup of
external orchestrators is added.

## Read-only Agent stages

Agent Inspect now supports PassThrough and Completion for existing image
artifacts and text results. The owner arms automatic progression. Target
Worker is routed by Client using the same isolated inference transport as
Lyra gates (Vision required for image inputs, otherwise ordinary eligible
models); target Orchestrator is claimed and completed through MCP. The
external orchestrator's inspect scope is a task contract, not a new
sandbox on its independently available tools. Worker receives no tools,
project paths or chat history. Direct successful dependencies' summaries
are bounded and included as context; output summaries are journaled and
visible in the card. PassThrough forwards the original verified image IDs.
Generate may bind text fields directly to a successful Agent summary.

Each attempt is persisted before dispatch, role and revision checked
before completion, and never replayed on restart. Pause/disarm/owner
cancellation revoke pending agent attempts and require explicit retry.
Worker cancellation signals the inference reader; external claim
revocation cannot stop unrelated external execution, but rejects results.
Only Inspect is supported; Work, new artifact writes, editor dispatch,
and automatic wakeup of an external orchestrator remain future work.

## Text bindings between stages

Generate inputs support `{"kind":"summary","from":"agent-step"}` in
addition to literals. The dependency is implicit and must refer to an
earlier Agent action. Only a currently succeeded source's latest text
summary can be resolved; the catalog destination must be a Text control.
Normal field validation applies, including length and multiline rules.
The bound string is data, never graph code, a command, a path or a grant.
No coercion to numeric/select/asset fields, truncation or historical
fallback. The exact normalized submitted values are stored in the child
receipt, and the journal deterministically replays resolution from the
then-current result. Retrying or revising the source invalidates only
its dependent branch, while old receipts retain their original prompts.
The paused parameter editor permits switching existing text fields
between literals and earlier Agent results and displays the resolved
current summary. There is no expression language or templating yet.

## Pipeline image reference transport v1

An owner-approved workflow may bind a required Assets field (exactly
image/png, max_count 1) to standard LoadImage.image. The stored graph uses
the placeholder __lyra_reference__; see the [img2img registry example](../crates/lyra-agent/fixtures/comfyui-reference-workflow.json). Registration verifies the live node
schema and skips the placeholder choice only for that explicitly bound
input. At execution every reference must resolve to an exact successful
pipeline child receipt. The Client sends at most four distinct PNGs,
8 MiB total, in a separate authenticated start request. Compute validates
base64, content digest, PNG header/dimensions (up to 4096 per side) and
exact binding coverage. It substitutes only generated digest filenames.
A private per-process input directory is passed to the owned ComfyUI
process; live inventory checks the actual filenames. The directory is
retained with the process until termination. Crash leftovers may remain
in OS temp storage. No arbitrary paths, remote URLs, custom client graph
references or owner project writes. PNG header validation is not full
image decoding or an OS sandbox; registered graph/custom nodes remain
owner-trusted. No automatic resizing; select a smaller PNG if over budget.

Generate may now bind `{"kind":"artifacts","from":"selected-step"}` to a
registered asset field. Existing dependency invalidation and immutable
child receipts apply. The UI shows the upstream image binding; initial
creation is via plan JSON or MCP, not a general image upload picker.
Unregistered graphs and standalone manual generation with references
are not supported in this slice. No 3D or animation transport yet.

## Owner-confirmed Work stages

Agent target Worker, access Work supports Completion and PassThrough.
Each dispatch is an explicit local-owner action with exact node/model
selection; ordinary auto advance and MCP cannot launch Work. Existing
project grants, Pi runtime, workspace locks, queue, approval policies and
attachment validation are reused. The Work message appears in the same
project chat and has a reserved request identity. Input PNGs are attached
as existing visual references, not copied into the project as files.

The journal records the attempt before enqueue under the shared
conversation admission lock. A separate durable queue commit may fail:
reconciliation checks the exact reserved message receipt and never
re-enqueues a missing attempt. Successful Work uses only the completed
queue handoff (bounded summary); unknown/attention waits for normal
queue recovery. Failed/missing/cancelled Work blocks progression.
Pause/disarm do not falsely mark active Work stopped; cancellation
goes through the normal queue and completion is reconciled even while
paused or after restart. Previously dispatched Work uses kernel
ReplayRequired after invalidation, requiring explicit owner authorization
and another explicit dispatch. Project edits are not rolled back.
No new-artifact output, copying original generated assets into project
paths, automatic Work dispatch or external orchestrator Work target yet.

## Owner-confirmed original PNG export

An Export action (`{"kind":"export","from":"chosen-step"}`) consumes
exactly one successful image artifact and passes through the same
immutable original. Local owner selects an existing approved primary or
additional project root and a relative PNG path. Requires current
file-mutation policy and an exclusive guarded project lease. The Client
validates exact receipt ownership, SHA256 and original PNG bytes, then
journals the destination and attempt before no-clobber publication.
Unix reuses anchored descriptor-based guarded creation. Windows pins
the root/directory chain without delete sharing and uses same-directory
temporary file publication with persist_noclobber; this is not a general
sandbox or a defense against every adversarial local filesystem race.
No existing file is replaced, no implicit root grants, no directory
creation requested. One original up to 32 MiB per stage.

Successful export records root ID, relative path and digest as a summary
for direct dependent agents and retains the original artifact identity.
On failure/restart the run blocks; inspect any destination left behind.
Retry/revision of an upstream result never deletes project files and
requires explicit owner replay authorization before another export.
No automatic export, arbitrary binary formats, or batch publication.

## Restore immutable generation versions

A paused run can restore any retained successful Generate version even
after a failed retry or definition revision, provided current dependencies
are successful and no affected work/intervention is active. The owner
previews original images and exact submitted values in the card and
explicitly selects a version. The Client resolves the same run's original
successful receipt and verifies manifest membership, original bytes and
SHA256 under the current journal revision. No provider dispatch. The
journal appends a Restore event, points the current generation output to
the original child receipt, and retains the historical definition revision.
A restore creates a new history entry and invalidates only descendants.
Current plan parameters are unchanged; subsequent retry uses the current
definition. Work/Export descendants require explicit replay authorization
and no project files are reverted. Selection/review decisions and Agent
results are not independently restorable in this version. Old previews
are fetched on demand rather than duplicating their assets in every poll.

## Inline chat widgets

- A manual widget is inserted from the chat composer (generation action). An
  orchestrator can also propose a structured generation form or start a job
  with the same validated operation API and existing project permissions.
- Every Lyra-managed generation is a chat widget job or a generation step of
  a chat-bound native pipeline. A single submission coordinator creates a
  durable timeline entry before dispatch, including agent-initiated operations.
  MCP, manual submission and pipeline execution use that coordinator; no
  separate invisible generation path. This applies to registered Lyra
  generation providers, not arbitrary tools outside Lyra.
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

### Live editing of a run

The run retains its own immutable template snapshot and a bounded history of
plan revisions. Pause stops dispatch and revokes pending decision tickets;
running jobs may still finish and external edit leases may be completed.
A requested cancellation keeps the attempt Running until the executor
confirms termination or produces another terminal result. A refusal clears
the request, not the job. Unknown outcomes require reconciliation. A
cancelled attempt is retryable; previous work-agent side effects still
require an explicit replay release. Do not equate transport acknowledgements
with actual termination.

While paused, a trusted caller can replace a generation or agent action using
a compare-and-set plan revision. This covers prompts, parameters, source,
operation revision, agent instructions and input bindings. Validate the whole
candidate plan before mutating state. Block edits if the target or any
descendant is running, or if an edit lease overlaps. Retain the old definition
and results; invalidate only the edited step and its transitive dependents.
Unrelated running attempts may finish under their original step definition
revision. Each result records the revision of its step definition; the future
runner also needs immutable attempt inputs, authorization and artifact lineage.

The user or an authorized agent may propose changes, but the Client must
enforce the existing permission and source policy. Resuming does not approve
a new source or replay of work-agent effects. Promote a modified run to a
saved template only via a separate trusted save action. The transition engine
implements pause, cancellation bookkeeping and action revisions, not durable
storage, real provider cancellation or the widget. Graph insertion, removal,
reordering and branching are deliberately deferred.

### Widget decision control

Use three owner-selectable creative decision modes: Orchestrator (the chat
orchestrator decides), Lyra (the existing project router assigns an authorized
worker), Manual (the user decides). Prefer Orchestrator in new automatic
widget drafts; existing explicit human gates default to Manual. Template JSON
may propose per-gate defaults, but importing an agent-generated plan does not
activate automatic control without an owner-approved policy. The UI can switch
a pending gate to Manual or another authorized mode without changing the model
selected for the chat. The runner must authenticate the actual agent identity,
check visual/tool capabilities and bind callbacks to chat/run/gate/attempt.
If no suitable agent is available or its verdict fails, surface the problem
and offer manual control; never silently approve or choose a random result.

Decision tickets snapshot the candidate artifact identities. Taking over,
changing mode, retrying upstream work or beginning an upstream intervention
revokes old tickets; stale results cannot advance the pipeline. Persist the
current mode and decision provenance. Automatic creative approval is NOT
approval of MCP permissions, external API access, project writes, cost or
replaying previously dispatched work. Draft editing and generation submission
must also be mediated by the same chat widget coordinator. Do not expose UI
DOM controls directly to models: give them typed actions on authorized widgets.
The protocol currently implements selection/review gate transitions only;
widget draft controls, routing and UI remain runner integration work.

### Ordinary agent steps

A pipeline may include an `agent` step that uses the existing Client agent
execution and project routing, not a generator model. Examples include vision
quality checks, Blender MCP corrections and integration into a Godot project.
Choose orchestrator or worker; the runner resolves an available authorized
model and supplies the instruction and staged input artifacts. The requested
`inspect` or `work` access is a ceiling, never a grant. Inspect must not expose
project writes, mutable terminal or write-capable MCP tools. Work uses existing
permissions, approvals and conflict coordination. Do not invent a separate
unrestricted agent runtime for pipelines.

Agent output is explicitly pass-through (forward existing artifacts after
successful checking), artifacts (verified staged output), or completion
(no artifacts, use an ordering dependency). A negative quality verdict
blocks descendants and surfaces feedback. Ordinary text is not completion;
the runner must authenticate a structured result and validate it. Previous
work-agent dispatches may have changed project files even if they failed.
Invalidation marks those steps replay-required; an explicit owner release is
needed after current dependencies complete. Never claim to roll back project
side effects when restoring a staged artifact.

A manual or agent request can start a single operation widget or select an
existing saved pipeline. If none matches, the agent can propose a temporary
validated JSON plan bound to the current chat/project. A trusted save action
can promote that plan into a reusable project or global template. Saved plans
are data, versioned separately from run state, with no inherited execution
grants. A running plan uses its own versioned snapshot, not the mutable saved template. All generation within
agent steps also routes through the same visible submission coordinator.
The current protocol engine models the agent state transitions; dispatch,
chat widgets, template storage and enforcement of access are runner work.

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
second art knowledge base or fixed Art Generation/Documentation fields.
Provide a user-defined list of named project folders with a short purpose
description and a root-relative reference to an existing authorized directory.
Examples: Documentation, Reference images, Models, Scenes, Audio or Shaders.
Expose the names, purposes and references in agent project context, not a
second copy of directory contents. Resolve against pinned authorized roots;
references are advisory context and never expand file/terminal permissions.
Preserve relative references in portable settings and require re-selection
for missing roots on import. Do not move or copy existing project files.
Use existing file tools; treat directory contents as untrusted data.
Generated artifacts are staged until an authorized project write is requested.

## Implementation order

1. Shared validated catalog (this change).
2. Compute adapter, local ComfyUI lifecycle and verified workflow registration.
3. Shared LLM/generation resource admission, cancellation, progress and artifact handling.
4. Authenticated catalog and job RPC; equivalent owner-configured external API adapter.
5. Generic inline chat widget and source selector; persistent job cards and preview by result type.
   Add a native pipeline runner and human gate cards over the shared job API.
6. MCP tools using the same operations, validation, permissions and queue.
7. User-defined named project folder references with import/export and owner UI.
8. Add image, mesh, rigging and animation workflows only after end-to-end testing.

The catalog and local ComfyUI transport are now implemented as library building
blocks. The transport supports local health, node inventory, approved graph
submission, queue/history state, pending cancellation and saved image retrieval.
Compute now has an owner-only managed process service and System panel. The
owner selects an installed Python executable and ComfyUI directory (main.py).
The process starts on an OS-selected loopback port, without a browser, logs
to the Compute logs directory, and is stopped only through its owned child
handle. Starting/stopping/configuring uses the existing idle inference admission
guard; API health is distinguished from process startup. The first internal image job executor now shares FIFO inference admission
and reserves the physical Compute snapshot for the whole job, including
cleanup. It verifies text residency, unloads only non-pinned Lyra Ollama
context runners, empties an idle managed RustingStrata runner using its
existing restart path, and starts a fresh dedicated ComfyUI process. Explicit
pins, unknown residency and a manually started ComfyUI are conflicts.
It submits once, polls queue/history, downloads bounded saved image bytes,
and terminates its own process even on cancellation/error. If cleanup is
unverified, the reservation blocks new work until the local owner confirms
stop. The executor currently retains outputs only in memory (64 MiB total),
uses coarse status and a fixed 30-minute job deadline. Text weights reload
on the next normal inference; no automatic pin eviction, GPU memory
estimation, concurrent generation, or instant provider interruption.
External direct requests to local engines are not coordinated by Lyra.
No production submission RPC is exposed: local workflow registration is implemented,
but chat ownership, durable artifact transfer and widget integration are still required. Custom nodes remain owner-trusted Python code, not sandboxed.
Installation/autostart and actual GPU integration tests remain outstanding.

### Owner external PNG edits

In the paused pipeline card, open the active Generate version, download an original PNG, edit it in any external editor and choose the replacement PNG (up to 32 MiB). The owner confirms the exact replacement; the Client binds it to the current revision, version and image ID. One image is replaced per operation; other batch images remain unchanged. The new immutable receipt is marked external_edit, retains original submission provenance, and can be selected, restored, exported or passed to downstream generation under existing limits. No editor process, arbitrary filesystem path, provider dispatch or project write is authorized. Dependent stages invalidate; independent results remain. Work/Export effects require explicit replay. PNG signature and size are checked as with existing generated images; this is not full image decoding.

### Portable pipeline library

The owner can save the replayed current plan under a new name, then load it into the New Pipeline draft of any project. The Client persists a bounded global library (64 templates / 4 MiB) with history-independent entries. JSON interchange is strictly `{"schema_version":1,"plan":{...}}`: no node mapping, run state, receipts, output artifacts, export destination, agent grant or auto-advance authorization. Import validates the supported plan schema without running anything. Reassign each generation source to a Compute in the target project; operation/revision compatibility is checked by the existing dispatch path. Review literal inputs and agent instructions before sharing or running a template; they may contain project-specific text. Deleting a template does not affect independent runs. Imported plans start with ordinary owner-controlled gates and auto disabled.

### External image generation (initial adapter)

Client can use an existing project-authorized API connection whose discovered models include GPT Image IDs. The fixed operation `api.image.generate` exposes model, prompt, size and quality; it sends one non-streaming request to the configured `/images/generations` endpoint with PNG output and expects one inline base64 result. The contract follows OpenAI Images API; compatible endpoints must implement the same contract. No arbitrary URLs, redirects, file references, provider downloads or automatic retry. The API slot is reserved and project admission checked before dispatch. Direct image generation and a pipeline CloudAdvance are owner-launched only; auto progression skips cloud steps. A successful response becomes the normal immutable image receipt. Cancellation before dispatch is supported; an already sent request may complete and be billed, and a valid returned image is retained. Network/response failures are uncertain and never automatically replayed. Cloud drafts and image-to-image cloud edits are not supported yet. Downstream local generation can consume a cloud result within existing reference limits. API credentials are not copied into plans or receipts.

### Named project folders

Project Settings → General includes up to 16 named directory references (name, purpose, authorized root, relative directory). Existing roots are pinned; changing or removing a root makes mismatched references unavailable rather than silently retargeting them. Unassigned and missing references remain visible for reselection. No directory is created, copied or granted additional access. Valid references appear in list_projects and ordinary Chat/Work conversation context as advisory JSON; Export can prefill a named destination but still requires the existing root identity, path and explicit no-clobber confirmation. Settings transfer stores relative paths and source root indices, never old root identities; import maps explicitly selected roots and leaves missing directories unassigned. Legacy compact imports with omitted roots conservatively remap only the primary folder.

### Registered GLB output transport (first 3D slice)

Owner-approved registered Compute workflows may declare exactly `model/gltf-binary` and use the standard SaveGLB node; history is read from the saved `3d` output list. Client-submitted untrusted checkpoint graphs remain PNG-only. GLB 2.0 containers are validated for size, header, chunk lengths, JSON version and no URI fields; this is not full mesh/rig/animation validation. The existing bounded chunk and digest transfer stores GLB in a separate typed manifest (same private project blob quota, never an ImageAsset). Owner can download, manually select/review, restore and export the original GLB to an approved directory. PNG reference inputs to registered workflows remain supported; GLB is not a vision input and cannot be sent to agents or another generation stage as a file reference yet. Actual mesh/rigging/animation model workflow presets, GLB re-import/external editing, animation-specific transport (BVH/FBX), viewer and real GPU/Godot testing are subsequent slices. No new custom nodes or models are installed automatically.

### Declarative registered workflow adapters

New owner-registered workflows can specify `"output":{"node":"7","history_key":"generated_meshes"}`. The output node must exist in the fixed graph and report output_node=true in live ComfyUI inventory. Retrieval selects exactly that node and history list, then uses the existing bounded loopback /view transport and validates the declared media type. No URLs, executable extraction code or paths in the output descriptor. Existing registered definitions without output retain the legacy SaveImage/SaveGLB mapping and unchanged revision. An owner may mark an exact binding with `"owner_reviewed":true` for custom node scalar controls (or the existing one-PNG staged reference adapter). Registration through the local Compute owner route requires separate `"confirm_owner_review":true` when either explicit output or reviewed input is used. This is a trust decision for the specific fixed graph and mutable inputs, not a sandbox for custom nodes; do not approve untrusted definitions. Inventory type/choice/bounds checks still apply. The unrestricted node mapping is not available to remote Client workflow imports. The registry still only supports the installed PNG and GLB binary adapters and one homogeneous output per job; new binary formats and asset input transports require reviewed implementations, not arbitrary descriptor-provided code.

### Generic generated file transport

A locally reviewed registered operation may declare any valid MIME token and an explicit `output.extension` (1–16 lowercase ASCII letters/digits, no leading dot). E.g. `output: {"node":"12","history_key":"animations","extension":"bvh"}` with `output_media_types:["application/x-bvh"]`. The output descriptor selects one history list, validates the exact filename extension, and retrieves bytes through the same bounded authenticated transport. Unknown formats are treated as opaque files, not parsed, previewed, executed, or forwarded to Vision. PNG/GLB retain existing byte validation. File manifests store the declared type and extension, hash and size; downloads are attachments and exports require owner confirmation and the exact declared extension. Old GLB receipts deserialize through the legacy alias, and their extension is inferred only for backward compatibility. Existing registered PNG/GLB definitions preserve revisions. This slice still requires one homogeneous output per job. Registered staged reference inputs now accept any exact declared media type (one file per field, four files / 8 MiB total per request). Client resolves current successful pipeline artifact receipts and rejects mismatched or conflicting format declarations; Compute rechecks type, extension, hash and destination's owner-approved binding, stages under a digest-derived basename in its temporary input directory, and never accepts a caller-supplied path. Legacy PNG-only wire references remain compatible. Unknown formats remain opaque; semantic correctness is the workflow owner's responsibility.

### Multiple output slots and staged file lists

Registered workflow definitions may use `outputs: [{ "node":"12", "history_key":"images", "media_type":"image/png", "extension":"png" }, {"node":"13", "history_key":"animations", "media_type":"application/x-bvh", "extension":"bvh"}]`. Use either output or outputs, not both. The set of media types must equal operation.output_media_types, and each node/history pair must be unique and live output_node=true. Each declared slot must return at least one durable saved output. All outputs share the same 64-artifact/64 MiB job budget and 32 MiB individual cap. Client stores PNG previews and opaque files in one receipt; identical digests with conflicting format declarations are rejected. For mixed results, use manual Select to choose compatible inputs or a single export artifact. A reviewed asset field may specify asset_list_json:true in its binding and max_count up to 4; Compute substitutes a JSON-encoded string of safe digest-derived basenames, preserving input order. The custom node must explicitly accept that string contract. All files still share the 8 MiB reference request budget. Legacy scalar bindings and single-output revisions are unchanged. No arbitrary graph-edge list injection, unknown format preview or auto-execution is added.

### Format-preserving external artifact edits

The owner may download any generation result, edit it externally and return a replacement through the active version's artifact control while the pipeline is paused and idle. The original manifest fixes the media type and extension; the browser provides only bytes and the matching extension, never a path, executable, new type or editor command. The new immutable receipt preserves all other artifacts, including mixed PNG and opaque file outputs, and invalidates dependent results using the existing journal. Previous receipts and restore behavior are retained. The PNG and GLB validators still apply; arbitrary opaque file formats are not semantically validated or executed by Lyra. Limits remain 32 MiB per edited file and the existing job budget. The legacy PNG-only request without an extension remains supported. Editing an already exported project file is not automatic.

### Negotiated chunked generation inputs

Client discovers reference_upload version 1 and its limits through the authenticated Compute capabilities request. It sends a registered submission and a manifest of immutable digest, media type, extension and byte size. Compute checks project grants, owner-approved destination bindings and format compatibility before reserving one generation transfer slot. Each base64 chunk represents at most 256 KiB raw data; exact offsets and lengths are acknowledged. Commit consumes the upload once, validates the completed files and their SHA-256 digests, then starts the existing registered workflow execution. Abort, disconnect and 120 seconds of inactivity release the staged upload; a consumed job identity cannot be reused in the connection epoch. Old Compute versions use the previous inline route only within its four-file/8 MiB limit. Current chunked transport safety ceilings are 64 distinct files per job, 32 MiB/file and 64 MiB total, with the catalog's own input count and compatible media types still enforced. Bytes are still buffered in memory, so these ceilings are not yet owner-adjustable or disk-streamed. The new route does not change output, edit, export or Vision size budgets.

### Disk-backed reference staging and Compute owner limits

The negotiated upload protocol now writes raw chunks directly into exclusive files in a private temporary directory. Compute checks free space on the actual staging volume at admission (not an atomic disk reservation), verifies file length and SHA-256 from disk in bounded blocks, and transfers ownership of that same directory to the managed ComfyUI process. PNG header and GLB container checks remain; the GLB reader loads only bounded JSON metadata and the binary chunk header. Partial writes poison the upload; explicit abort, idle expiry, normal disconnect or process cleanup drops the temporary directory. Local owner settings under ComfyUI now expose reference_limits (max_count, max_file_mib, max_total_mib). Capabilities advertise these effective settings; Compute independently checks them on admission and commit, including legacy inline submissions. Existing settings default to the prior ceilings (64 files, 32 MiB/file, 64 MiB total). The owner can lower these limits; raising the hard ceilings is a separate change requiring Client storage, output and export work. Client still buffers the reference batch; output storage and transfer are unchanged. This supersedes the earlier in-memory Compute upload description.

### Client disk-backed generation transfers

Client resolves input identities from successful receipts of the same pipeline and checks the declared MIME, extension, size and digest through a private file handle. Reference uploads read the pinned handle in bounded blocks, hash transmitted bytes again before commit, and reject changes; only legacy Compute fallback builds a bounded inline base64 request. Received output chunks write directly to a private, quota-accounted pending file. The declared length reserves logical project storage quota; exact chunk acknowledgements, streaming digest, format validation and a second file verification precede atomic no-clobber publication. Existing identical blobs are independently verified and reused. Receipt persistence still precedes remote release. Failed downloads drop the temporary file; strictly recognized orphan pending filenames can be swept after the normal startup grace period. Restore verifies historical file handles without loading entire artifacts. This replaces the earlier Client in-memory transfer description. Current protocol and storage ceilings are unchanged. Compute output retrieval, browser download, project export and external editing still need disk/streaming work before larger ceilings are safe.

### Compute disk-backed generation outputs

The existing loopback /view transport now reads saved output bodies in bounded blocks into anonymous temporary files, hashing bytes as written. Declared media type and known PNG/GLB format checks remain. Both individual and remaining batch limits are enforced before accepting an excess block; a valid Content-Length exceeding the budget is rejected early. Compute checks free space on the temporary volume before dispatch and retrieval (not an atomic reservation). Cancellation and deadline checks run between reads; a blocked HTTP read still relies on the existing HTTP timeout. Completed jobs retain file handles and immutable size/digest metadata instead of Vec payloads. Scoped read requests seek and read a single block; repeated offsets remain valid. Terminal release, disconnection, failure and cancellation drop temporary handles; ComfyUI's own saved files are not deleted by Lyra. This supersedes previous output RAM buffering. No wire schema change; older clients remain compatible. The 32 MiB/file and 64 MiB/job output ceilings remain, as do the existing Client quota and browser/export/edit limits.

### Streaming project publication

Owner-approved export resolves exactly one artifact from the current successful pipeline receipt and opens the private content-addressed file with streaming format/digest verification. The existing journal records the approved root identity and relative destination before any project mutation. The guarded workspace layer copies in bounded blocks, verifies the exact length and SHA-256 of the bytes being written, rechecks permission between blocks and before publication, and publishes without overwriting an existing destination. Unix uses anchored directory descriptors and an existing parent (no directory creation); Windows retains pinned directory handles and no-clobber publication. Failed validation or permission revocation before publication discards the temporary file. The export executes in a blocking worker, preserving admission and the existing uncertain-outcome/no-replay rules. Current export size ceiling remains 32 MiB; browser downloads and external-edit ingestion remain separate buffered paths.

### Streaming owner artifact imports and downloads

External editing now sends the selected File as a raw authenticated binary POST, with bounded query metadata (scope, exact version, artifact identity, extension, size). Client streams to an anonymous private temporary file, hashes the received bytes, enforces exact size and a 120-second upload deadline, and admits at most two concurrent streaming imports. Commit rechecks chat, pipeline revision, pause and active generation version under the existing admission lock. The original manifest fixes the media type and extension. Source bytes are independently verified and published via the existing quota-accounted pending generation file; retained siblings are validated from disk. Legacy JSON/Base64 routes remain supported at their existing bounds. Downloads resolve a successful scoped receipt, validate the original file, and stream octet-stream blocks with exact Content-Length. Browsers exposing a usable File System Access save picker can pipe directly to disk; other browsers use the previous bounded Blob fallback. Visual previews remain buffered. No new external paths, format-specific editor integrations, or automatic project overwrite. All prior size ceilings remain unchanged.

### Larger disk-backed artifacts

The shared generation protocol now bounds disk-backed opaque files at 256 MiB/file and 512 MiB per generation or reference batch. The maximum count remains 64. PNG preview/inline paths retain the 32 MiB individual ceiling; the legacy reference request remains four files/8 MiB total, and legacy Base64 external edits remain 32 MiB. Compute owner settings retain existing values by default and can raise input limits or configure output limits independently up to the shared ceilings. Runtime checks both configured and format/transport safety ceilings. Client manifest validation, storage, typed references, project export and streamed owner edits use the shared disk-backed ceilings. Old peers must retain conservative output settings until both applications are upgraded. Browser downloads above 32 MiB require direct file saving or project export; previews remain bounded. The existing 512 MiB per-project media quota is still independently enforced, including historical versions and pending files. Larger persistent quotas and further resource accounting are separate follow-ups. No per-generator special cases or automatic deletion of referenced history.

### Autonomous installed-node mode (owner opt-in)

Compute's ComfyUI settings expose a single `allow_installed_node_graphs` opt-in, subordinate to paired generation. No per-node or per-graph registration is required. This is a trust decision for the locally installed Python packages, not OS or Python isolation. Only enable it for a trusted Compute and trusted paired clients. Built-in API nodes are disabled for the dedicated autonomous process; custom nodes themselves may still have the ordinary ComfyUI process privileges, including filesystem/network access. No automatic node installation is performed.

When inventory is absent or older than ten minutes, authorized paired discovery can start a temporary managed ComfyUI process under the existing physical generation reservation, collect object_info, and stop it. Pinned/external text runners remain protected. The cached inventory is informational and live validation is repeated before dispatch. MCP capability discovery supports `query`, `offset`, and exact `classes` schema retrieval.

Use the existing generation_validate/start/draft API with a graph envelope:
```json
{
  "policy": "installed_nodes_v1",
  "nodes": {
    "1": {"class_type": "AnInstalledNode", "inputs": {}},
    "2": {"class_type": "AnInstalledExporter", "inputs": {"mesh": ["1", 0]}}
  },
  "outputs": [{"node": "2", "extension": "glb", "media_type": "model/gltf-binary"}]
}
```
Class names above are illustrative, not built-in adapters. Exact schemas and choices must come from the selected Compute. Optional output history_key selects a specific saved file list; omitted means select matching extension in the exact output node's successful history. For a previous generated file, add an assets map keyed by its actual SHA256 with chat_id, job_id and format (media_type, extension); put {"lyra_asset":"hash"} in the receiving input. Client resolves only exact completed receipts in the same project and uploads verified original bytes through the existing chunk transport. Compute binds private filenames only after manifest verification. Existing limits, project grants, revision checks and job idempotency remain active. Direct user-uploaded attachments and native pipeline temporary-graph stages are not added by this mode.


### Project-file references for autonomous graphs

When the selected Compute advertises project_file_references, call generation_reference_file with client_project_id, chat_id, node_id, root_id, path and format (media_type, extension). Use its returned assets map and loader_input in the installed_nodes_v1 envelope. The approved root is on the Client; a path must be relative to that root, not a filename on Compute. The descriptor contains a SHA256 identity and a root-relative path. At launch the Client rechecks the existing project/worker grant, takes a guarded project lease, copies the exact original bytes to private bounded disk staging, and rejects changed content. The existing reference chunk transport sends those bytes to the dedicated Compute input directory. No separate ComfyUI upload, project write, or API upload is needed. A busy project may need to finish its guarded work before snapshotting. This supports existing project files, not direct chat attachment imports or native pipeline temporary-graph stages.

### Local artifact collection and project publication

A managed generation receives a fresh `lyra-job-*` output directory under
the installed ComfyUI output directory. Successful native prompt history
must still identify each requested saved output. Compute stages only those
declared files through a pinned directory handle, validates size and format,
and hashes the original bytes. It does not retrieve the bytes through the
loopback HTTP view API. The output directory is retained for local inspection;
ordinary ComfyUI output disk usage remains the owner's responsibility.
Existing output limits and paired chunk transport are unchanged.

`generation_export` publishes an artifact from an exact successful
project/chat/job receipt to a relative path under an approved project root.
It checks file-mutation permission and uses guarded streaming no-clobber
publication, including the original SHA256. The parent must exist and the
extension must match. This enables export of intermediate and final assets
without transferring binary content into the orchestrator's context.
Failed old receipts do not provide an authenticated artifact manifest, so
arbitrary files in historical ComfyUI output directories cannot be recovered
via this tool. Internal unsaved tensors are not exportable.

### Compute generation storage

The local ComfyUI configuration exposes an optional absolute
`generation_directory` (for example `D:\AI\Lyra\Generation`). When set,
Lyra creates and uses the following subdirectories:

- `output`: persistent per-job `lyra-job-*` output directories.
- `input`: manual ComfyUI input directory; paired reference uploads use
  private directories under `temp` instead.
- `temp`: reference upload staging, anonymous artifact staging, private
  managed Python scratch, and ComfyUI temporary previews. Disk-space
  checks use this volume. Temporary files keep their existing ownership
  and cleanup semantics.
- `cache`: Python bytecode and default common library caches; explicit
  existing model cache environment variables are preserved.
- `logs`: the managed ComfyUI process log.

The Python executable, working directory and installed model locations are
unchanged. Only child-process environment variables are configured;
Windows-wide TEMP and other applications are not changed. If the selected
storage becomes unavailable, generation reports failure instead of silently
using the system temporary directory. Clearing the setting preserves the
previous default behavior. Existing artifacts are not moved or deleted.

This controls Lyra-managed generation data and the normal ComfyUI/Python
storage paths, not arbitrary trusted custom node writes, explicit external
caches, the operating system's paging, or the application's general settings.


### Portable installed-node pipeline stages

A native pipeline may contain `plan.graph_templates`, an optional array of
self-contained installed-node graph definitions. They are stored by Client
with the plan and the portable pipeline library, not in Compute's global
owner-reviewed operation registry. Existing plans without this field retain
their registered-operation behavior.

Each entry contains:

- `operation`: the usual generation catalog operation (id, revision, label,
  fields and output_media_types).
- `graph`: an installed_nodes_v1 envelope with API-format nodes and explicit
  saved outputs, **without** an assets map.
- `bindings`: a mapping from exposed field ID to an ordered array of
  `{node,input}` targets. Scalars bind exactly one input. Required asset
  fields bind one filename slot per artifact, in order, and max_count must
  equal the number of targets.

An ordinary Generate action references the exact template operation ID and
revision and uses existing Literal, Summary and Artifacts input bindings.
No concrete source receipt IDs are embedded in reusable templates. During
dispatch Client resolves only successful current artifacts of that pipeline,
constructs an exact source manifest, and sends the resolved graph through
the authenticated GenerationValidate RPC. The returned graph must match
the resolved graph; the existing GenerationStart/upload transport rechecks
revision, manifest, permissions and live schemas. Client commits the stage
and child receipt atomically after checking the pipeline revision again.

This works with an empty registered catalog when autonomous installed-node
generation is enabled on the selected Compute. It does not install custom
nodes, change Compute permissions, register global operations, or allow
cloud dispatch of portable graphs. Owner-controlled selection/review gates,
pause, retries, auto progression and library source remapping are unchanged.
Graph templates are fixed for a plan; ordinary paused-step input edits
continue to work. A different graph definition requires a new plan/template.


### Interactive portable pipeline inputs

Declare owner-editable inputs as operation fields with graph bindings. A scalar
can fan out to multiple node inputs. An integer field explicitly listed in
`randomize_fields` supports new variants without changing the prompt.
A required blank text input or empty project-file selection blocks dispatch
until configured. Owner edits and repeats atomically invalidate dependent
stages and disarm automatic progression; historical outputs are retained.

A portable Generate stage can bind an Assets field to
`{"kind":"project_files","files":[]}`. The owner browses approved project
roots or named folders and selects compatible files in loader-slot order.
The count must match the graph's declared asset slots. The picker is not a
recursive scan, does not admit new roots, and does not upload arbitrary
outside-project files. A selection is pinned by digest and verified again
at execution under current project grants. The portable library clears
instance-specific file pins. Optional or variable-size reference sets
require a graph definition that supports that behavior.

A read-only Agent with completion output can supply a Generate text field
via a Summary binding. The owner can request refinement of the last successful
prompt using free-form feedback; the Client revises the Agent, invalidates
dependent stages and rearms the existing automatic runner. Worker-target
Agents can run through existing Lyra routing; orchestrator-target Agents still
require an active MCP orchestrator. Manual Select/Review gates retain their
configured decision mode. A previous generated batch can also be restored
directly without inference, after receipt and artifact verification.


### Native input UX, variable collections and media normalization

Fields marked `advanced: true` are grouped under a collapsed Additional
section in the owner widget. The desktop launcher provides native file
multi-selection and folder selection; the owner-only picker correlates the
result with the launcher request, maps the selected paths to existing
project roots, and pins bytes through the usual guarded reference reader.
No new folder grant is created. The project browser remains a headless
fallback. Folder selection reads direct compatible files, not subtrees.

Portable graph templates can specify `asset_min_counts` per Assets field.
Without it, ordinary slot bindings keep their old exact-count semantics.
Variable trailing slots must actually be optional in the live loader schema
and the graph must remain connected. `asset_lists` declares a field whose
single STRING target accepts a JSON array of staged filenames; it defaults
to minimum one when required, zero otherwise. The maximum defaults to the
transport ceiling of 64 files; configured Compute limits and byte budgets
still apply. Do not silently duplicate, truncate or invent assets.

Asset input media constraints may be concrete MIME types or `image/*`,
`audio/*`, `video/*`. These families are not artifact MIME types. A template
can declare `asset_normalize_to: {field_id: "image/png"}` (or audio/wav,
video/mp4). Client materializes a revision-bound normalization manifest over
verified source digests. Compute preserves the original uploaded files and
converts only private staged copies before resolving loader filenames and
revalidating the graph. The original source format remains the upload
contract. Already matching formats are passed through. Shared source
references must agree on their normalization intent.

Image conversion uses the configured ComfyUI Python/Pillow with an explicit
raster decoder allowlist and 4096-pixel dimension bound; animated sources
supply the first frame. Audio/video conversion uses an owner-installed
FFmpeg found in absolute PATH directories, fixed demuxer/codec choices,
restricted input pipes, private outputs and configured byte/time limits.
Some codecs/containers require additional local support, and containers
that cannot be read from a pipe can fail. The feature does not download
executables or accept arbitrary shell commands. It is an input normalization
facility, not yet a standalone conversion editor/export UI.


### Compute-managed media collection loaders

The Compute executable embeds the Python source of Lyra's collection nodes.
At each non-restricted managed ComfyUI start it materializes the source into
a fresh, process-owned directory under the configured generation temporary
storage and supplies an additional custom_nodes search path using
`--extra-model-paths-config`. No ComfyUI installation files are modified, no
dependencies or third-party code are downloaded, and the directory lives
only as long as the owned process. Restricted generation does not load it.
The loaders require the job's private staged input directory, not arbitrary
local paths. Inventory discovery reports the actually imported node classes
and their list execution flags.

- `LyraLoadImageList`: ordered IMAGE and inverse-alpha MASK lists; different
  image sizes are preserved. Raster images are decoded on CPU, first frame.
- `LyraLoadImageBatch`: one IMAGE/MASK tensor batch, same dimensions required.
- `LyraLoadAudioList`: AUDIO list from PCM WAV, decoded sample budget.
- `LyraLoadVideoList`: lazy VIDEO list from MP4, only registered when
  ComfyUI's installed VIDEO API is available.

All use the STRING input `files`, a JSON array of private staged filenames
bound by `asset_lists` or `lyra_asset_list`. At least one file is required,
and transport and decoded-resource budgets remain in force. A zero-reference
workflow needs its own compatible branch. The list output maps compatible
downstream nodes independently; a batch is a single tensor. Neither implies
that a diffusion model jointly conditions on every reference. Verify that
the actual downstream graph supports the intended semantics.

Regression checks cover private source materialization, restricted-mode
exclusion, real inventory metadata, path rejection and ordered collections.
The Python test also exercises real tensor decoding when Pillow, NumPy and
PyTorch are installed. Video registration in that test uses an API stub;
a real ComfyUI run remains necessary for end-to-end verification.


### Inline pipeline jobs and iterative generation

Owner generation-list responses derive pipeline_run_id and pipeline_step_id
from the durable Begin/ExternalEdit journal. This is presentation metadata:
standalone generation cards omit those receipts, while pipeline stages render
their own current receipt, progress, cancellation, outputs and version history.
The original generation/status/export APIs remain available. Completed
Select/Review gates retain a visible preview of their selected artifacts.

An owner can revise a portable Generate action to bind an existing compatible
Assets field to `{"kind":"previous_result","version":0,"assets":[sha256]}`.
The version belongs to the same stage, is zero-based, and is not a DAG edge.
A normal repeat retains its original bindings. Revisions check selected
artifact membership and the runner resolves the exact successful historical
receipt, reopens verified bytes and checks the destination media and transfer
limits. Later successful attempts do not change the pinned version.
New runs cannot contain historical bindings; saving a portable template
restores the original binding or an unconfigured project-file input.
The graph must already support the intended conditioning/editing input.
An arbitrary text-to-image graph is not silently converted to image-to-image.

Native COLOR schema literals are validated as six-digit RGB hexadecimal
strings. This handles RenderMesh.background without node-specific exceptions.

### Composable pipeline library modules

The owner can compose two saved portable templates by selecting an output step and an external input field. The protocol derives typed ports from declared graph operations, Select/Review gates and Agent summaries. It rejects incompatible MIME families and known disjoint count ranges; actual artifact counts, formats, permissions and installed graph schemas are still checked at dispatch. Registered operations without saved portable schemas are not inferred. Composition copies definitions, namespaces appended steps, portable operation IDs and source aliases, rewrites internal dependencies and binds the selected port through the existing Artifacts or Summary binding. Later module roots wait for the preceding terminal stages, including manual gates. Modules are an optional contiguous ordered partition of the flat DAG for collapsible display. Multiple modules are built by repeated composition; existing plan limits remain in force.

An idle live run can append a library template from a completed output. The append journal stores the portable module snapshot and link, preserving existing step IDs, receipts, version history and source assignments. The owner maps the new module's sources and auto-advance is disarmed. Replay rebuilds the same graph even if the original library template is deleted. Retrying an earlier stage invalidates downstream stages; retrying only the appended stage preserves upstream results. No permissions or execution grants are inherited from a template.

The global reusable template library is available through the authenticated orchestrator MCP without additional per-template sharing settings. The read-only tools pipeline_library_list, pipeline_library_read and pipeline_library_compose require a valid project/chat context. Compose returns a new definition without saving or executing it. On explicit owner request, `pipeline_library_create` saves a portable plan under a fresh template ID; `pipeline_library_update` replaces its full definition and `pipeline_library_delete` removes only the saved template. Both require the exact content revision returned by `pipeline_library_read`, checked atomically under the store lock. Mutations require an active approved project/chat; they never dispatch work or change existing runs, receipts or artifacts. The owner UI refreshes shared library entries and their ports while open. Template definitions (including prompts and instructions) are reusable across projects; no runtime receipts, project-file pins or grants are transferred. Execution still requires the existing project and Compute permissions.

### Shared pipeline context

`plan.shared` stores a single prompt and verified project-file references. Explicit `shared_prompt` and `shared_references` bindings resolve to ordinary scalar and project-file bindings at readiness and dispatch, with optional per-stage suffix and extra reference pins. Independent literal, artifact and summary inputs are unchanged. Composition preserves the outer context and namespaces only module step/source/operation IDs. Shared context updates are journaled plan revisions, disarm auto-advance and invalidate only affected consumers and their descendants, retaining previous receipts. Template export clears shared and local reference pins. Existing plans without the new fields remain valid. The UI currently exposes image reference selection; other reference media can be declared by portable plans.

### Live project documentation

For current project art rules or other Markdown context, set plan.documentation to a map of exact consuming step IDs to arrays of project-relative Markdown file or folder paths (primary project root). Designate once when creating a template; paths are preserved when composing modules and read fresh on every dispatch, with no extra model call. Only Worker Agent stages and Generate stages with exactly one shared_prompt binding are supported. Select only relevant approved Markdown, never secrets, and keep the total under 8 KiB per stage and the target prompt limit. Do not copy document contents into reusable prompt suffixes if a live document binding is appropriate. Changes to documents are used on the next execution or explicit repeat, not retroactively. Client resolves paths through the current provider's project grant and pinned primary root; directory enumeration is deterministic and bounded, only regular Markdown is read, and missing/oversized/non-UTF-8 inputs stop the stage. Generation validates the effective prompt against the operation schema; portable graphs must match exact Compute validation after reading again at dispatch. Actual submitted inputs are retained in generation receipts, while templates retain paths only. Worker Inspect and owner-confirmed Work receive the document text as context, not grants. Raw fixed graphs, terminal commands, decision gates and external orchestrator Agent claims do not consume documentation in this version. Editing bindings is available in draft configuration; existing completed stages are not automatically invalidated by external file edits.

### Live project reference images

For persistent style images use plan.reference_paths, mapping consuming Generate step IDs to arrays of project-relative image file/folder paths. Each designated step must have one explicit shared_references image field in a portable graph. Client reads current compatible images recursively at each dispatch, deduplicates by content with owner shared and local reference pins, enforces field cardinality and transfer limits, and records the exact attempt snapshot. Assign only relevant paths in the primary project root, never guess filenames or put these paths in masks or upstream artifact slots. Composition preserves bindings; templates retain paths, not file contents or project-specific pins. A missing, empty or incompatible explicitly selected input stops launch rather than silently dropping references. Folder scans include supported images only, with bounded depth and count. The resolved snapshot is validated against the exact graph and rehashed during the existing transfer; journal replay uses the recorded pins instead of rereading the filesystem. Existing runs without paths remain unchanged. Configuration is available in draft; already completed results are not retroactively invalidated.

### Client-only Terminal stages

A Terminal action declares a command, ordered upstream artifact steps, one or more exact output filenames and MIME types, and a deadline. It runs only in the Client native terminal sandbox, without a Compute assignment, network or interactive stdin. The project terminal mode and deadline policy are reused. The runner stages verified copies into a fresh isolated workspace, with relative input/manifest.json and input/<group>/<index>.<ext> paths. It collects only declared output/<name> files after successful process cleanup and validates their size, format, digest and total budget before publishing ordinary image/file receipts. The actual project is not mapped into this sandbox. Export remains explicit. Commands are limited to 4000 bytes and require installed Client-side tools. Terminal children use the existing journal, cancellation, version history and scheduler; approval prompts and bounded log tails appear in the pipeline card. Existing permissions are not expanded. No arbitrary host file access or automatic replay after interruption.

### Unified Generation surface

New quick generations are named one-step native pipeline runs, created via pipeline_create before normal owner advance. Ready registered operations store an optional exact catalog Operation snapshot in registered_operations for parameter editing and typed ports; the actual current catalog and revision are still mandatory at dispatch. Fixed custom workflow templates (fixed_graph:true, no extra bindings) preserve the normalized installed-node or restricted checkpoint graph exactly. The same Compute policy validates it again on every launch. Fixed workflows with concrete reference pins are instance-only and cannot enter the reusable library. An owner may revise a fixed graph, using normal plan revision/history invalidation. One-stage cards hide redundant step numbering and automatic-advance controls; the same card can attach more library stages. Unstarted one-stage drafts support owner/controller transfer and discard with a durable tombstone to prevent delayed requests from recreating them.

The chat has one Generation creation entry, with quick generation by default and access to library/composition and advanced plan JSON. New user-facing operations use the existing pipeline executor. Low-level generation receipt/validation/dispatch endpoints are retained for workers and backwards compatibility; old standalone receipts and drafts are displayed in chronological order with native runs and are not rewritten or automatically re-executed. The orchestrator is instructed to create one-step plans rather than new standalone jobs.

### Lazy Compute residency (supersedes per-job generator teardown)

Successful paired generation keeps the last dedicated ComfyUI process warm only after confirming an empty provider queue. A subsequent job can reuse it within the same authenticated connection epoch, project, chat, launch policy and input-directory mode. The prior output slot is archived on the configured output volume, a fresh pinned slot is created and private input files are replaced before dispatch. Supported ComfyUI versions force output-node reruns while retaining upstream cache; older versions with --cache-none reuse the process without execution caching. Unknown flag support, changed scope/policy and failed or cancelled jobs use verified termination rather than unsafe reuse. ComfyUI controls individual model caching; Lyra does not impose a one-checkpoint limit on arbitrary multi-model graphs.

Actual text execution, explicit model loading/pinning and benchmarks release retained generation residency under physical admission. Automatic text-context negotiation may release the generator before the first inference request to measure real available memory; manual context planning does not. Opt-in startup warmup cannot displace a generator already used in this Compute session. No idle timeout or additional user setting. Pins and external/manual processes are not automatically evicted. Catalog inspection reads persisted last-observed inventory; real generation revalidates the live graph. Missing inventory can be discovered on CPU while text weights are resident; GPU-specific custom nodes may require a later explicit live refresh. Private staged inventory is not exposed or persisted. Failed lifecycle transitions never replay submitted work. Full GPU and native Windows process-reuse tests are still required.

### Focused card pages

The default Client pipeline presentation is Cards: a single stage at a time,
with previous/next navigation, a stage selector, and an execution progress
strip. It follows running/ready stages until the owner explicitly visits
another stage; "К текущему этапу" resumes following. The selected display mode
(Cards, List, Blueprint) is a local UI preference and reset-layout returns it
to Cards. Draft templates also expose a single-stage editor. Navigation never
changes the plan, starts a generation, alters permissions, or changes the
stored run. Non-decision input galleries and parameter summaries are folded;
Select/Review candidates remain visible. Successful Generate artifacts have
direct original download / replacement controls on their stage (replacement
still requires the paused idle run, active version, original format and
existing confirmation). Existing version history and restore use the same
verified receipts and journal transitions. This is presentation only, not
universal artifact intervention or a full-run checkpoint system.

### Managed generation storage

Portable graphs use relative save prefixes or the bundled `LyraOutputDirectory` STRING node for custom exporters that require an explicit output directory. It resolves the active ComfyUI output root at execution and deliberately invalidates its cached value. This follows the selected Compute's persistent generation storage configuration and isolated job directory rather than embedding a drive letter in the library. It is not a general path selector or a grant to write into projects. Client reference and external-edit snapshots use private `generation/staging` under the Client data root rather than system TEMP. Windows pipeline Terminal scratch lives in the portable build parent's `pipeline-scratch` directory, outside the private Client/Compute installation roots; other platforms retain their existing temporary workspace behavior. Existing sandbox boundaries are preserved.
