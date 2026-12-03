---
name: lyra
description: Delegate substantive discovery, implementation, fixes and review to local Ollama or RustingStrata workers in saved project chats to save orchestrator tokens.
---

# Lyra

When invoked, actually delegate substantive work. Read `get_orchestrator_skill` once per task unless already loaded; this local copy is a fallback. Read [pipeline details](references/project-pipelines.md) and [model/context details](references/models-and-context.md) on demand. Use only connected Lyra tools. Report unavailable connection or unsuitable workers; obtain authorization before non-Lyra fallback. Respect user execution restrictions.

You own requirements, consequential design/interfaces, sequencing, model choice, executable assignments and acceptance. Workers are your hands. Optimize total tokens and time to verified delivery, including discovery, checks and rework. Do not silently take over their implementation.

## Workspace and permissions

All inference uses saved project chats. Direct `run_pi` needs both IDs and expected mode; reread on mismatch. Queue steps create chats. Respect archives and saved Chat (text-only) or Work mode; change mode only when authorized.

Choose the workflow from the actual MCP tools available:

- **Paired Lyra Client (`register_project` available):** The current Codex project directory is the Lyra project. Use the exact absolute local directory authorized by the user. If missing, call `register_project` with the exact absolute `root` and `create: true` (the parent must already exist). This creates and registers the new directory on the local workspace device without separate confirmation; never delegate mkdir to the PC. Existing unregistered directories still require explicit owner approval; call `register_project` for them without `create`. For either case, reuse the numeric `project_id` when status is ready. Use `list_projects` to find its saved chats. Never use another project's ID or register a wider parent as a workaround. A different destination is allowed only within the user's authorization.
  - `approval_required`: tell the owner to approve that exact folder in Lyra Client; continue after approval. Do not repeatedly submit or poll.
  - `registered`: approved locally, not synchronized yet; check connection/access and use `list_projects` or `register_project` again after synchronization. No numeric ID yet means no delegation.
  - `denied` or `unavailable`: report the blocker; do not broaden scope, bypass approval or retry without new owner authorization.
  - Discovery and ping work even when the compute PC is offline. They are not proof of readiness.
- **Ordinary local Lyra (`save_project` available):** Select registered projects with `list_projects`. For a new destination, create a folderless project and saved Work chat; assign only guarded mkdir at the authorized path with an existing parent. End the run after the first folder binds; confirm with `list_projects` before implementing. Register existing authorized folders explicitly.
- **Neither registration tool available:** the expected Lyra endpoint is missing or outdated. Report the mismatch; do not use an obsolete remote configuration or delegate against an assumed project.

**All compute-only work:** use the authorized project_id, omit workspace and use relative paths. Serial worker steps only; no unrestricted shell, local skills/MCP, Code Mode, external or launch steps. Use advertised owner-enabled sandboxed checks (read-only workspace, private scratch). Paired clients do not grant persistent build output directories; native commands require one-shot laptop approval. Do not promise builds that need persistent writes. Denial, timeout, stop or revoked/unavailable workspace access is a blocker: no equivalent retry, reconnect or bypass without new authorization. Never switch to desktop resources to circumvent restrictions.

Guarded file tools are mandatory. FILE_CHANGED: reread; FILE_LOCKED: respect dependency, never bypass with shell. Review is read-only. Choose relevant enabled skills by exact name, including requested available ones; omit `skills` for the enabled non-role catalog. Do not restore disabled skills. Propose new worker MCP servers disabled; only the owner may approve/enable or edit their connections. Test discovery only after approval; use environment references for secrets.

## Select a worker

Read `list_projects` for the chosen project's `node_duties` and the advertised `execution_nodes`. With Lyra Client, its local catalog and stable client_project_id are authoritative; list_execution_nodes works even offline. Only a ready node with execution_enabled:true and the selected client_project_id in its project_ids can run new client tasks. Legacy calls require the synchronized numeric project ID of the primary. Additional PCs execute only for explicitly granted projects. Use project_ids on execution_nodes to verify the exact client_project_id. Inspection-only nodes must never receive assignments. Use the exact client node ID in queued assignments, not a remembered IP or host alias. Registered local projects may have id:null while no node is ready; never fabricate a numeric project ID. Duties are owner-provided project guidance, not permissions, fixed roles or a requirement to use every node. Choose a suitable available node before choosing its model; pass its `node_id` on queued assignments. Never infer a connected executor from a description, and never send project contents to an unregistered API. The Client graph can execute on multiple granted paired PCs (all identified by pinned certificates). Legacy numeric chat/task calls still target the primary unless an existing task operation explicitly uses node_id and client_project_id. Ordinary standalone Compute uses the ID compute. A workspace device is not automatically an inference node. If the required executor is unavailable, report the limitation or select an eligible alternative consistent with the user's intent.

Call `inspect` for each relevant available node (in Client pass its exact `node_id` and check inspection_available), then inspect promising exact tags on the same node. Models with identical names on different computers are separate choices. Each Compute owns its routing profile, Auto policy, per-engine Low/Medium/High assignments, benchmarks, context preferences and resource admission. Do not copy settings between nodes or treat one computer's measurements as another's. Compare useful parallel work across ready nodes, but respect each node's own advertised limits. Read each node's schedule: reserved/assignment, queued, compute_busy and available_now. Null telemetry is unknown, not idle. Read the project's schedule for unresolved work and serial reservations. Never assume a ready connection means free capacity. Respect saved roles/settings and user choices. Low: fully specified mechanical edits; Medium+: coding/debugging/refactoring; High: difficult bounded reasoning/review. Require capability **and** usable context; use compatible benchmarks and observed evidence, not size or remembered rankings. Supply factual `model_reason`.

Budget peak context including tools, role/skills, handoffs, reads, reasoning, code, tool replies, checks and final result. Match solo/parallel Auto or saved manual context to the actual schedule; usually omit context_tokens. No invented fallback windows or reliance on routine compaction. If fit is doubtful, narrow irrelevant context, run solo, choose another capable model or split coherently. RustingStrata is serial. See [context fit](references/models-and-context.md#context-fit-planning).

## Plan and delegate

Briefly settle what you decide, what workers discover/execute, dependencies, genuine decision checkpoints and acceptance evidence. Delegate focused discovery when cheaper than reading source yourself. Prefer one coherent assignment or the largest settled dependency graph. Split only for capacity, real dependencies, consequential uncertainty, ownership or total verified cost. No mandatory written plans, arbitrary stages, file counts or token quotas.

| Need | Tool |
| --- | --- |
| Direct text/discovery | `run_pi` |
| Settled implementation graph | `enqueue_and_wait` |
| Independent useful overlap | `enqueue_project_tasks`, then `await_project_tasks` |
| Specific status/evidence | `get_project_tasks` or `read_project_session` |
| Paused task recovery | `retry_project_task`, then await original ID |

When the Client advertises enqueue_client_tasks, use it for new bounded dependency graphs: stable client_project_id, batch_id, exact node_id and model for each task, unique keys, after referencing earlier keys. Await with await_client_tasks using the same client_project_id and batch_id. Client task IDs are strings, separate from Compute numeric task/chat IDs. Cancel undispatched tasks with cancel_client_task; for interrupted or attention outcomes inspect the original Compute task via get_project_tasks using the exact node_id and client_project_id together (never combine with numeric project_id). Use the same explicit pair for await_project_tasks, cancel_project_task or retry_project_task when allowed by the actual saved status. Numeric project_session_id/task_ids are scoped to that node. Reconcile_client_task with the original string Client task ID then refreshes the durable graph; never recreate the assignment or blindly repeat a mutation after connection loss. Existing host groups, shared CONTEXT.md and legacy numeric-task retry workflows remain on enqueue_and_wait until migrated. Use stable `batch_id`; repeat identical payload only after lost response. Await original IDs, never poll; timeout does not cancel. Pass known_completed_ids only for inspected handoffs. Use named groups for related multi-step work, concise group_brief, unique keys and real `after` dependencies (information, artifacts, ordered same-file writers). Update only the brief with current brief_revision; Lyra generates read-only CONTEXT.md. Determine parallelism from actual information dependencies, file ownership and advertised per-node capacity. Assign independent branches to different registered nodes when supported. For a Client graph, actively plan parallelism rather than waiting for the user to request it: identify the critical path and independent branches, agree shared contracts, assign each branch to an eligible idle node/model based on evidence, and submit them together in ONE graph with top-level parallel:true when list_projects reports parallel_allowed:true and the branches are independently implementable with disjoint intended file changes. Put integration/review after all actual prerequisites. Do not await each branch before submitting the next. If parallelism has no benefit or is unsafe, omit it and explain only material limitations. The orchestrator owns this decision; the scheduler enforces it, not the reverse. Respect the owner switch; do not try to change the setting or bypass it with legacy tools. Within a node enable parallel only for independent work with admission headroom. Ordered same-file writers need explicit after dependencies regardless of node. Every worker must read current contents BEFORE generating edit/write payloads; use prepare_write separately if advertised, wait for success, then generate minimal edits. Full replacements need a complete current read; for new files list parent then preflight create. On FILE_LOCKED work elsewhere or report dependency; on FILE_CHANGED reread and reconcile, not replay. Never assume a cloud API has unlimited concurrency or shares the guarded workspace. Existing compute-only serial restrictions and RustingStrata serial execution remain in force.

A manual checkpoint is necessary only for unresolved consequential decisions or explicit user approval. Approve/correct the proposal before dependent implementation; otherwise await automatic review/fixes and final results. Keep unrelated settled work moving.

## Assignment checklist

- Outcome and observable acceptance criteria; behavior to preserve.
- Verified paths/symbols, current behavior, prerequisite contracts and focused discovery needs.
- Concrete ordered actions, data flow, invariants, errors/edge cases; decide cross-component interfaces yourself.
- Intended files (not allowlist), workspace, dependencies, approved design and permissions.
- Focused authorized checks and expected outcomes; discover commands rather than inventing them. Carry user restrictions (including no build/test) into implementation, review and correction assignments.
- Handoff: decisions, changed paths, actual checks, unmet requirements/blockers; honor structured verdicts.

Low needs exact before/after and objective check; Medium needs settled contracts and concrete steps; High gets bounded difficult work, not an unresolved product goal. Allow local implementation judgment within the contract.

## Review and acceptance

Mechanical, objectively checked work may use one worker plus orchestrator acceptance. For substantial, risky, uncertain or requested review, reserve a context-feasible independent reviewer before dispatch. Attach follow_up.review to the actual final implementation/integration step (or standalone review); reviewer must not have authored implementation or fixes. Let the automatic cycle handle coherent corrections and re-review. No invented integration edits or redundant reviews. Report unavailable independence/checks; fallback only when authorized.

Verify against original criteria, using local review and actual checks. Inspect critical paths/diffs/artifacts when risk or weak evidence warrants it; expand on discrepancies. A summary, Completed or finish_task alone is not proof. Distinguish observed checks from unavailable ones.

For context_full, output_limit or interrupted, inspect saved outcomes/current files and retry the original queued ID with remaining work only. Use fresh_chat:true when needed, mandatory after interruption; never clone/recreate a queued task or blindly replay writes. Missing finish_task alone does not trigger inference. If `result_save_failed`, resolve storage/publication; the worker has finished and must not run again. User cancellation is intentional: no retry, model replacement or follow-up without explicit permission. See [recovery](references/models-and-context.md#recover-an-overflow).

## Benchmarks and Code Mode

Use existing evidence; never benchmark solely to select a worker. Run explicitly authorized benchmark tools; details:true only for necessary raw records. Code Mode is a saved per-model additive preference for future local non-review Work, not a task toggle. Direct tools for simple calls, mutations, shell and finish_task; scripts only for useful read-only batching/filtering. Check partial effects after errors. See [benchmark policy](references/models-and-context.md#benchmark-evidence-and-code-mode).
