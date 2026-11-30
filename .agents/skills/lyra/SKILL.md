---
name: lyra
description: Use Lyra MCP to plan and delegate text, implementation, fixes and independent review to local Ollama or RustingStrata workers in saved project chats.
---

# Lyra

Load the current server guide via `get_orchestrator_skill` once per delegated task (unless already loaded from that server). Read linked references on demand with its `path` argument. Local installation is a fallback. Use only connected Lyra tools; report an unavailable connection when local execution is requested.

**Operating principle:** the orchestrator owns requirements, consequential decisions, task specifications, worker selection and final acceptance. Lyra workers implement and verify; Lyra schedules dependencies, independent review, fixes and repeat review. Default to the largest settled graph, not repeated supervisor turns.

| Need | Tool |
| --- | --- |
| Text-only answer or transformation | `run_pi` in a saved Chat |
| Delegated code, including a single coherent change | `enqueue_and_wait` with automatic `follow_up.review` |
| Explicit direct execution or bounded discovery/review | `run_pi` in a saved chat, appropriate role |
| Useful independent orchestrator work can overlap | `enqueue_project_tasks`, then `await_project_tasks` |
| Inspect saved status/evidence once | `get_project_tasks` |
| Recover a paused queued task, including in a fresh chat | `retry_project_task` (original task ID, `fresh_chat: true` when a new history is needed), then `await_project_tasks` on the original task ID |

## Choose the model and workspace

Call global `inspect` once for a shortlist, then inspect exact candidate tags for eligibility and context. Honor explicit model choices and saved settings. Low is for exact mechanical fixes only; Medium or higher for coding/debugging/refactoring; High for difficult bounded reasoning and review that fits. Reserve an eligible independent reviewer before assigning writers when independent review is warranted. Never equate parameter count, intelligence tier or advertised context with usable working capacity. Use measured performance and prior actual task results when available. See [model selection and context](references/models-and-context.md).

All inference must belong to a saved project chat; never call Ollama directly or infer outside Lyra projects. Resolve existing projects/chats with `list_projects`; direct `run_pi` requires both IDs. Queue tasks create their own chats. All chats inherit registered project folders; `workspace` selects a registered root, not a new per-chat folder. Respect archive state and user authorization.

For a requested new directory on the host: create a folderless project with `save_project`, create a saved Work chat, and give it only the authorized bootstrap mkdir task. The first explicit guarded mkdir in a fresh empty folderless project without queued work binds the new directory as its only workspace; the parent must exist. Resolve unknown host paths by authorized read-only inspection. Finish immediately after binding, then confirm the folder via `list_projects` before queueing implementation. Register existing authorized destinations directly. Never broaden scope to a parent, silently relocate content, or bypass guarded tools.

Use enabled skills from `inspect`. Omit `skills` for automatic enabled non-role catalog selection, or select a small relevant set explicitly; include an available skill requested by the user. Workers load matching skills by exact name on demand. Never restore a disabled skill to bypass the user's choice. Role restrictions survive disabled role skills.

Configure worker MCP only with explicit authorization via `list_mcp_servers`, `save_mcp_server`, `set_mcp_server_enabled`, `remove_mcp_server`, and `test_mcp_server`. Prefer environment references for secrets. Tests discover tools, not execute them. Configuration applies to future local non-review Work runs, not Chat or LAN.

## Use the saved Chat or Work mode

Chat is text-only. Work is for file inspection, implementation, checks and review; new chats default to Work. For an existing chat inspect its mode, switch through `set_project_session_mode` when authorized, and pass the expected mode to direct `run_pi`. On mismatch reread the mode; do not silently override a user's explicit Chat choice.

## Lead the work; let Lyra execute the pipeline

1. Establish observable requirements and relevant project facts. Settle consequential design choices and reserve a context-feasible reviewer when needed.
2. Prefer one coherent worker assignment if it can reliably implement **and verify** the outcome; split only when capacity, uncertainty, ownership or end-to-end cost justifies it. See the capacity check below.
3. Submit all settled steps at once, including sequential dependencies and automatic review/fixes. Workers consume ordinary predecessor results without Codex approving each handoff.
4. Intervene only at a genuinely unresolved consequential decision, actionable blocker or exhausted recovery budget. Keep unrelated settled work moving. Inspect relevant evidence, correct minor textual decisions yourself, request a focused revision if necessary, save the approved contract in the group brief, and submit the largest remaining settled graph.
5. Accept the assembled result against the original request using actual changes, check evidence and independent review when required. A completion flag, worker assertion or reviewer verdict is not sufficient by itself.

If the user assigns implementation to local workers, do not write or silently finish their code yourself. Orchestrator planning, design decisions, textual corrections to a proposal and final verification are not a license to take over implementation. Preserve successful work and authorized scope.

## Delegate the full task

Choose the [pipeline](references/project-pipelines.md#required-pipelines) based on risk and capacity. For a small fully specified change with an objective focused check, one worker may implement and verify it; the orchestrator must inspect the evidence and accept the result. For substantial code changes, nontrivial refactoring, uncertainty, cross-component changes or when the user requests independent review, use `follow_up.review` on the real final implementation/integration step. Do not schedule a ceremonial review or fix chat for an already objectively verified mechanical edit. Reserve a reviewer that did not write the changes; exclude that reviewer from automatic fix candidates. If independence or essential verification is unavailable, report the limitation; use a fallback only when authorized. A standalone review is appropriate when automatic attachment cannot express the graph or direct execution was requested. Repeat review after fixes.

Do not make routine work pass through a design approval gate. Do not invent an integration edit, plan file or todo list solely to satisfy a pipeline. The shared group brief and task graph are the plan.

## Write actionable technical specifications

Local workers are the orchestrator's hands, not substitute project planners. The orchestrator owns the design, sequencing, cross-component decisions and acceptance criteria. Give each worker a detailed, executable technical assignment based on the actual project and the model's capacity; do not delegate unresolved product-level planning by passing the user's request verbatim. Keep a coherent assignment whole when the worker can execute and verify it reliably. Allow bounded implementation decisions within the agreed contract rather than micromanaging individual tool calls.

Every delegated step needs the applicable parts below, in proportion to complexity:

- **Outcome:** one observable deliverable, original acceptance criteria relevant to it, and what stays unchanged.
- **Evidence:** verified paths/symbols/behavior, predecessor contracts, or the first focused discovery action if exact facts are unknown. Distinguish known facts from assumptions.
- **Actions:** a short ordered implementation/check sequence with meaningful targets, data flow, invariants, errors and edge cases. Give enough direction to execute without designing the whole product again.
- **Dependencies and constraints:** intended components (not a file allowlist), approved interfaces/design, prerequisites, authorized workspace and user restrictions.
- **Verification:** concrete expected results and existing focused checks, or how to discover them. Never invent commands or claim an unrun check passed.
- **Handoff:** changes/decisions, paths, actual checks, unmet criteria and blockers; honor structured review/fix verdicts.

For Low specify exact before/after and a mechanical check. For Medium settle cross-component choices and provide actionable steps. For High give a bounded difficult decision or implementation with the same evidence and acceptance checks; allow justified local decisions. Detailed means actionable, not verbose or line-by-line code. A vague product goal such as "build a beautiful site" belongs in the shared brief, not as the sole worker prompt. See [calibrated task briefs](references/project-pipelines.md#calibrated-task-briefs).

## Plan and schedule implementation steps

Use a named group for related multi-chat work; create it with `group_name` and concise `group_brief`, then reuse the returned `group_id`. Update an existing brief only with its current `brief_revision` via `get_group_context` / `set_group_context`. Do not overwrite worker results or create CONTEXT.md manually.

Give steps unique `key` values. Declare `after` for every actual information dependency and same-file writer; automatic review/fix completion is part of prerequisite success. Use `parallel: true` only for independent work with sufficient memory and useful overlap. Keep intended paths in prompts; Lyra acquires locks dynamically. FILE_CHANGED requires rereading/reconciling; FILE_LOCKED requires independent work or a reported dependency, not a retry loop or shell bypass.

Prefer a single `enqueue_and_wait` with the entire settled graph (including sequential steps) and a stable `batch_id`. Reuse the identical batch after a lost response, never duplicate work. Use asynchronous enqueue only to overlap useful work. Wait on returned task IDs via `await_project_tasks`; timeouts do not cancel. Use `known_completed_ids` only for handoffs already inspected. Do not poll. On actionable attention, handle that issue before waiting again. See [queue and recovery](references/project-pipelines.md#follow-the-queue) and [large tasks](references/project-pipelines.md#large-tasks-and-group-cycles).

## Choose task granularity and context before work starts

For every nontrivial implementation, fix and review, check both demonstrated capability and **peak** working context for the actual solo/parallel schedule. Budget system/role/tools, skills, shared context, source reads, reasoning, generated code/tool arguments, checks, and final handoff with headroom. Use the saved manual context or `inspect.auto_context.solo_tokens` / `parallel_tokens` and reasons; usually omit `context_tokens` so Lyra selects at dispatch. No invented 4K fallback. Do not rely on compaction or output exhaustion as normal execution.

Choose models afresh for each new task using current requirements, configured roles, available context/VRAM and existing compatible benchmarks. Do not learn rankings or preferences from previous task outcomes or unrelated chat history during active development. Include a brief factual `model_reason` for each queued model assignment; optimize total verified delivery (including prefill, loading, review and rework), not just raw generation speed. Current project files, declared prerequisites and verified handoffs remain the source of truth.

If fit or capability is doubtful, narrow to a coherent verifiable outcome, reduce unnecessary reads/skills/history, choose another capable model or run solo. Split only when this improves likely time to **verified** delivery, including model load, prefill, handoffs, checks and rework. Do not force a number of steps, files or tokens. One file may need ordered passes; several coupled files may belong in one task. High with a small context is not a reason to assign the whole project. When independent review is needed, budget the reviewer separately. See [context-fit planning](references/models-and-context.md#context-fit-planning).

## Honor user cancellation

A user stop or `cancelled_by_user` is intentional, not model failure. Do not retry, replace the chat/model or finish the stopped work yourself until explicitly asked to resume. Do not stop unrelated work unless requested. A missing write/edit tool in Chat or Review is intentional; in Work it is a runtime issue, never permission to use shell as a substitute.

## Use Code Mode selectively

Use [benchmark evidence and Code Mode policy](references/models-and-context.md#benchmark-evidence-and-code-mode) to choose the mode. It is a saved per-model additive preference for future local non-review Work, not a per-task override or a replacement for context planning. Prefer direct tools for simple calls and all guarded mutations, shell and finish_task. Use scripts only for useful read-only batching/filtering with supported tools. Verify actual state after a script error before retrying.

## Recover context

Read the structured context/work_progress diagnostics and actual saved tool outcomes. For context_full, choose a larger supported window when useful history warrants it, or a fresh compact handoff. For interrupted work after restart, inspect saved tools and current files, then explicitly resume the original task with `fresh_chat: true` or cancel it; dependent work stays waiting. The original task specification is retained. For output_limit, continue only remaining work; do not assume a specific token cap or replay successful writes. For a recoverable queued task (`context_full`, `output_limit`, `interrupted`), use `retry_project_task` on the original task ID as the primary recovery path. If a fresh history is needed, set `fresh_chat: true`; Lyra creates and binds the continuation chat itself while preserving the assignment, dependencies and workflow. Never manually copy/clone the chat, call `create_project_session` for its continuation, or enqueue a replacement task to recover it. Await the original task ID, not the new chat ID. Only direct non-queued work uses a separately created chat when needed. A missing finish_task confirmation alone does not require another inference. A normal stop or mutation is not proof of completion; explicit blocked/incomplete results are not successful handoffs. For unresolved file_conflict, inspect current files and recover only remaining work after its prerequisite ends. See [recovery procedure](references/models-and-context.md#recover-an-overflow).

### Benchmark several models

Use `start_benchmark_batch` for an explicitly authorized ordered full benchmark list, `start_code_mode_benchmark` for an agent-only comparison, and `inspect` for saved results and queue state. Do not start expensive benchmarks simply because a task needs a model. See the [benchmark policy](references/models-and-context.md#benchmark-evidence-and-code-mode).

Agent benchmark V3 compares five fixed-seed short scenarios at the saved manual or actual Auto Solo window, held fixed across OFF/ON runs, plus a separate native Ollama retrieval profile at 25/50/75/90% of that working window. Compare actual measured fill, not just requested percent. Do not compare older V2 timings directly. Inspect per-scenario recommendations and failure diagnostics; no actual Code Mode calls means no Code Mode efficiency evidence.
