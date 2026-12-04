---
name: lyra
description: Delegate substantive discovery, implementation, fixes and review through Lyra Client to eligible Compute, API and Open WebUI models in project conversations.
---

# Lyra

When invoked, actually delegate substantive work. Read `get_orchestrator_skill` once per request unless already loaded; this repository copy is a fallback. Read [pipeline details](references/project-pipelines.md) and [model/context details](references/models-and-context.md) only as needed. Use the actual MCP tools advertised by the connected Client. If the Client or suitable workers are unavailable, report the blocker; do not silently implement everything yourself or bypass user execution restrictions.

You own requirements, consequential design and interfaces, model selection, sequencing, precise worker conversations and acceptance. Workers discover and implement within those contracts. Optimize the total time and tokens to verified delivery, including review and rework.

## Architecture and project access

- Client owns projects, local files, groups, conversations, durable execution records, Pi Runtime, global AGENTS.md, worker skills, MCP connections and permission enforcement. Compute provides inference and its own model settings, resource admission and benchmarks. Client may run on the same machine as Compute or another device. No main/default Compute or implicit workspace on the inference machine.
- Projects have a stable Client ID independent of nodes. Use the exact user-authorized absolute local folder. `register_project` with `root` registers it; `create:true` creates one new missing directory under an existing parent without separate approval. Existing unregistered folders require approval on Client. Never create it on Compute or register a wider parent as a workaround.
- `approval_required`: ask the owner to approve that exact folder and stop retrying until authorized. `registered`: retain the returned client_project_id. `denied` or `unavailable`: report the blocker. Folder registration does not authorize any inference node.
- The owner manages each project's node grants and duties from its settings in the project tree. Pairing is not a grant. For an external API, authorization permits data egress; Open WebUI distinguishes denied, Chat-only and Chat + Work. Work requires the explicit project grant AND an exact model with successful tool-calling evidence. Chat-only is never eligible for a Work message.
- The emergency pause can suspend all project execution without deleting grants. Do not change it, re-enable access, broaden folder scope or bypass an owner denial yourself. Native checks are only available on eligible Compute-backed Work via Client's sandbox, with project permission and per-command owner approval. API and Open WebUI have no native checks.

## Choose nodes and models

Call `list_projects` and `list_execution_nodes`. Check the exact project, its node_duties, parallel_allowed and schedule. Duties are optional, project-specific routing recommendations for the orchestrator (not permissions, fixed roles or a requirement to use every node). Empty duties mean no specialization. Prefer relevant duties when they match the request and current capabilities; you may choose another suitable authorized worker. Duties apply to Compute, API and WebUI.

Choose only a ready node with execution_enabled:true, the exact client_project_id in project_ids, and the required Pi/model capability. Inspection-only or Chat-only nodes cannot run new Work. Check schedule.available_now, reserved/message, queued, text_active, compute_busy/api_busy and unresolved project work; ready is not idle. Read `inspect` with the exact node_id when inspection_available. On Compute, inspect promising exact model tags on that node for context, quality, benchmark and routing evidence. External inspection returns the discovered catalog and capabilities, not GPU benchmarks or a guarantee of inference. Use exact model IDs (including the advertised RustingStrata prefix when needed), never a display alias or fabricated Auto tag. Model identity is (node_id, model). Never assume equal names imply equal quality, context or resource fit.

Use available evidence and the user's preferences: Low for fully specified mechanical work, Medium+ for coding/debugging/refactoring, High for difficult bounded design/review. Prefer capability and feasible context over raw speed or parameter count. On WebUI the effective per-model context is the manual override, then catalog limit, then 8192; for API use the configured context. Compute owns its effective context and Auto rules. No per-message context override in Client. Do not change model settings or run benchmarks unless authorized. Budget the peak working set and include a factual model_reason. See [model/context details](references/models-and-context.md).

## Projects, groups and chats

The Client owns the visible conversation tree. Do not manage a separate execution queue. Use the actual MCP schemas: `create_chat_group`, `create_chat`, `get_project_chats`, `get_chat_group`, `await_chat_group`, `send_chat_message`, `await_chat_message`, `cancel_chat_message`, and `resolve_chat_message`.

- Reuse the user's project. Inspect existing groups and chats with get_project_chats. Create a group for a coherent objective; a chat is a worker conversation, not a disposable job. Continue an appropriate existing chat when its previous message has settled.
- For independent branches or ordered implementation and review, create_chat_group can create up to 16 chats with their initial Work messages together. Supply client_project_id, stable group_id, human-readable name and chats with unique keys, exact node_id/model, name, message, role (implement/fix/review), model_reason and real after dependencies referring to earlier chat keys. Use parallel:true only with project permission and independent eligible nodes. Empty groups can be created without starting inference. See [conversation examples](references/project-pipelines.md).
- For a single new chat use create_chat (stable 32-character lowercase hexadecimal chat_id, optional group_id), then send_chat_message. Continue a chat using the same chat_id and a new stable message_id, exact node and model, message and explicit role. The Client supplies confirmed conversation history. Do not resend a message under a new ID to recover a lost response.
- Await the original group with await_chat_group or a single message with await_chat_message. Use the returned group_id, chat_id (chat row id) and message_id. Timeout_seconds is 1–3300, default 3300; timeout is not cancellation. Only cancel a queued message using cancel_chat_message. Read current history instead of polling tightly.

Give each worker precise outcomes, observable acceptance criteria, verified paths or focused discovery, ordered actions, contracts, edge cases and constraints. Split only for real dependencies, context, risk or capacity. Same-file writers and integration/review must depend on their actual prerequisites. Each node handles one Work message at a time; no automatic replacement or same-node parallelism. Default serial; overlapping parallel groups must all opt in. Review is read-only. Do not invent unsupported workspace, skills, context_tokens, follow_up or other fields. Do not send work directly to Compute.

Use guarded file tools. Read current contents before editing; list parent before creating; use prepare_write if advertised. Delete only intended files or empty directories inside the authorized project; inspect current file first (read with for_delete:true for supported binary files). FILE_LOCKED: respect dependency. FILE_CHANGED: reread and reconcile. No unrestricted shell, desktop access or approval bypass.

## Review and recovery

For substantial, risky or requested review, use an independent eligible reviewer with adequate context and evidence; explicit role:review. If review identifies blockers, continue the existing implementation chat with role:fix or create a bounded fix chat, then send a new read-only review message. Check actual files/diffs/tests where necessary; status Completed, finish_task or a summary alone is not proof.

Unknown/attention outcomes block admissions to the affected project. Do not replay writes or replace an uncertain worker. Recover proactively when possible:
- Read the exact affected chat and message with get_project_chats and inspect the saved error, available receipts and tool activity. Inspect the actual authorized project files and any possible external tool effects using already available permitted read-only tools. A worker summary or lack of a receipt is not evidence that no changes occurred.
- If the inspection is conclusive and the worker is no longer active, call resolve_chat_message with client_project_id, chat_id, message_id and inspection (a factual 1–2000 byte summary of the checks, observed changes, external effects and remaining work). The user need not click a button. It closes the message as failed, preserves the original error and inspection, and blocks its dependants. Other eligible queued messages may resume; it does not mark success, undo files or replay work.
- If the tool rejects active work, wait for that existing execution to settle; do not bypass the guard. If you lack direct authorized access, cannot determine possible external effects, or the project grant is unavailable, leave the message unresolved and ask the owner to inspect/resolve in Client. Never fabricate inspection or request a wider grant to clear the lock.
- After resolution, verify current group/chat state and continue the existing chat with a new message for only the verified remaining work. Explicitly replan blocked dependants as necessary. Do not repeat the original message or infer that it succeeded. Respect user cancellation and permission denial.

Report real checks, unmet requirements and blockers. Never invent permissions, model limits, available tools or successful execution. Keep the owner in control of external data transmission and native checks.
