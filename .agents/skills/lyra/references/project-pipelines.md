# Client project conversations

The orchestrator owns design, decomposition, dependencies, node/model choice and acceptance; workers own all source discovery, code and project-file changes, builds, tests, integration, review and fixes. Never perform implementation directly, even for small fixes. Delegate routine checks and use compact worker evidence plus targeted authorized project verification (filesystem, terminal, browser or Computer Use for the resulting website) to make decisions. Lyra state and operations are MCP-only. Never use the browser UI, computer-use, direct HTTP/REST/WebSocket, shell, host filesystem or another connector to interact with Lyra. If MCP is unavailable or insufficient, report the blocker; do not fall back. Client owns the project, groups, chat history and execution scheduling. The scheduler does not choose substitute nodes.

## Register and inspect

Use the exact authorized local directory with register_project; create:true only for a new missing directory under an existing parent. Existing unregistered directories require owner confirmation. Retain client_project_id. Archived projects, groups and chats are read-only; only the owner can restore or delete them. Do not retry a deleted group or chat ID. Verify eligibility, duties, orchestration_strategy, parallel_allowed and schedule with list_projects, list_execution_nodes and inspect(node_id). Newly registered projects default to granting already configured nodes; pairing alone does not grant access to existing projects. Check actual saved grants. Open WebUI requires Chat + Work permission and a verified exact Work model. API grants authorize data egress, not native commands.

## Coarse planning example

For a new animated landing page, establish shared selectors, responsive breakpoints, visual direction and file boundaries in the group context. A reasonable parallel plan is one worker owning HTML and styling, another owning a self-contained animation/interaction module with a small agreed interface, then a targeted final review of the actual combined page. Assign the larger or critical branch to the more suitable fast worker; the slower Compute can own the bounded module if its expected finish fits alongside the main branch. If the requested page must be a single file or the animation work is tiny, one implementation chat may be better; a separate node can check independent risks when useful. Do not invent extra assets, divide the page into a chat for every section, or assign each read/edit/check to a different worker. Integration and fixes belong in an existing responsible implementation chat when feasible. Evaluate total time including handoffs and review, not the number of tasks.

## Create a group with initial conversations

Call create_chat_group. Example schema (replace IDs with discovered values):

```json
{
  "client_project_id": "PROJECT_ID",
  "group_id": "feature-implementation-review",
  "name": "Feature implementation and review",
  "parallel": true,
  "chats": [
    {"key":"left","node_id":"NODE_A","model":"MODEL_A","name":"Component A","role":"implement","message":"Precise contract, files and checks","model_reason":"Observed suitability"},
    {"key":"right","node_id":"NODE_B","model":"MODEL_B","name":"Component B","role":"implement","message":"Independent contract and disjoint file changes","model_reason":"Observed suitability"},
    {"key":"review","node_id":"NODE_C","model":"MODEL_C","name":"Independent review","role":"review","after":["left","right"],"message":"Read-only verification against actual changes and original criteria","model_reason":"Independent author and context"}
  ]
}
```

Use parallel:true only for independent branches on eligible nodes and with project permission. API and Open WebUI may host several independent workers on the same node/model up to schedule.max_slots, considering active_slots, free_slots, queued work and unresolved reservations. Compute currently accepts one paired Client stream. Default false is serial; overlapping groups must all opt in. Dependencies refer to earlier chat keys. At most 16 initial chats (transport maximum, not a recommended task count). Prefer the smallest useful set of coherent branches. The result contains visible group and chat IDs. Await with await_chat_group using client_project_id and group_id, timeout_seconds:3300 by default. This is a blocking wait, not a polling API. Do not interleave status queries or commentary for unchanged running work. If the wait times out, repeat it on the original IDs; use get_chat_group only for an actual decision or recovery. A Codex host must allow tool_timeout_sec of at least 3600; use setup_orc on explicit setup/update requests. An empty chats array creates an empty group (parallel:false).

## Shared group notes

Set optional context in create_chat_group to seed the shared CONTEXT.md before dispatch. Include only common verified decisions and interfaces, not each chat's individual instructions. The limit is 8192 UTF-8 bytes. Get and update with get_group_context and update_group_context (project/group IDs, exact revision and complete text). On conflict reread and merge. Work receives the latest snapshot on execution, and grouped workers can read or update via dedicated tools; Review is read-only. Chat receives a snapshot at admission. Existing group retries never overwrite its memory. No complete histories are shared between different chats.

## Continue a conversation

Use get_project_chats with client_project_id, optionally chat_id, to discover groups, chats and recent history. create_chat creates an empty chat in a project or group with client_project_id, optional group_id, name and a stable 32-character lowercase hex chat_id. Then call send_chat_message with client_project_id, chat_id, a stable message_id, node_id, model, message and role. Reuse the actual chat_id for follow-up. Supply the returned chat row id and latest_message.message_id to await_chat_message, together with client_project_id. New message IDs are for new messages, not replaying uncertain effects. MCP sends Work messages; ordinary Chat in the Client UI is a human-owner feature, never an orchestrator fallback.

## Workers and evidence

Specify concrete outcomes, preserved behavior, verified paths or focused discovery, shared interfaces, ordered work, constraints, edge cases and observable checks. Low requires exact mechanical instructions, Medium a settled contract, High a bounded difficult problem. Client injects the guarded worker protocol automatically, including tool ordering, conflicts, verification honesty, group notes and finish_task. Do not copy that boilerplate into message. State only task-specific checks, interfaces, file boundaries and acceptance criteria. Account for capabilities when planning: native checks are Client-side, offline/read-only with private scratch and individual owner approval, only when supported and enabled. API/WebUI have no native checks. MCP tool calls follow the owner-selected independent server policy; delegated MCP approvals use the same exact-request mechanism as terminal approvals but are outside the filesystem sandbox.

Independent review follows actual final implementation; it must not write. If blockers remain after known results, continue implementation/fix and reviewer conversations with explicit roles. Unknown/attention: inspect the saved message through MCP and establish actual authorized file and external effects from MCP evidence and targeted authorized project inspection. If conclusive and no worker is active, use resolve_chat_message with client_project_id, chat_id, message_id and inspection (factual summary, up to 2000 bytes). This is the MCP equivalent of closing after inspection: failed, not completed; no rollback. Dependent messages are blocked and other eligible queued messages may resume. If access or evidence is missing, leave the lock in place and ask the owner. Never create a replacement group or replay the message. Continue the existing chat only with verified remaining work after resolution. A wait timeout is not cancellation; repeat the long wait on the same IDs, not the submission. cancel_chat_message cancels only queued Work.

## Acceptance

Delegate critical-change inspection and authorized checks proportionate to risk; inspect targeted authorized project evidence or run focused verification when needed for acceptance or recovery. Direct access to Lyra remains MCP-only; do not take over implementation. Report changed files, behavior verified, checks not run and blockers. The orchestrator owns acceptance even when every worker reports success.


## Delegate a saved image

For a settled source message in the same active project, inspect `available_images` in `get_project_chats` (with chat_id), `await_chat_message`, or the latest messages of `get_chat_group`. These are original image identities and metadata, not visual observations. Explicitly attach only the needed images when calling `send_chat_message`:

```json
{
  "image_refs": [
    {"chat_id":"SOURCE_CHAT_ID","message_id":"SOURCE_MESSAGE_ID","image_id":"EXACT_IMAGE_ID"}
  ]
}
```

Include the usual destination project/chat/message/node/model and task arguments. Up to four distinct images, 32 MiB combined original size. The destination worker receives the exact saved originals through its existing `read_image_quality` tool; start at preview, request high/original or an original-pixel PNG region when needed. A text-only orchestrator can delegate visual inspection without seeing pixels. Do not copy Base64 into task prompts, claim to see metadata-only images, invent IDs, or replay a capture to improve quality. Other chats do not receive access implicitly. Archived, deleted, unsettled or cross-project source messages are not valid grants. For now, create the destination chat first and use send_chat_message for image delegation rather than the group seed arguments. External Codex attachments are not automatically visible through MCP. If the host exposes the actual original bytes, submit them once using send_chat_message.images (array of {mime_type,data}, standard base64 without a data URI prefix, up to four images and 32 MiB decoded total). Prefer image_refs for subsequent delegation. Never invent base64 from visual tokens or assume that a screenshot visible to Codex is available as a file. If the bytes cannot be accessed through authorized host capabilities, ask the owner to attach the image in Lyra. images and image_refs are mutually exclusive.

The built-in orchestrator with owner-enabled Vision may also use its session-local `read_orchestrator_image` tool for an owner attachment ID or a settled worker source chat/message/image. It uses the same preview (default), high, original and original PNG region profiles as Work, within its aggregate 4 MiB inline budget. Prepared pixels are sent once in the next inference request; the saved transcript contains text receipts only. Prefer delegating routine visual checks. Do not equate provider image processing with Lyra compression.

### External Codex local image files
If the owner-provided image is exposed as a real file **already under an approved Client project root**, use `send_chat_message.image_files` with relative paths, e.g. `[{"path":"screenshots/frame.png"}]` or `[{"root_id":"EXACT_ADDITIONAL_ROOT_ID","path":"frame.png"}]`. Client snapshots the original into the destination message without returning bytes to the orchestrator or requiring Base64 in tool arguments. Use only one of image_files, images, image_refs. The selected worker must have Work permission and the project must be idle (no guarded session). Subsequent delegation uses image_refs. Never guess a path, scan Codex private sessions, move a file without owner permission, or use absolute paths, traversal, aliases, or URLs. A Codex attachment without an accessible file cannot be recovered automatically: ask the owner to attach it in Lyra or explicitly save it to an approved project root. If a submission response is lost, inspect the existing message first; a retry by path must still resolve to the exact original bytes.
