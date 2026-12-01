---
name: lyra
description: Save orchestrator tokens by delegating substantive discovery, text, implementation, fixes and review to local Ollama or RustingStrata workers in saved project chats.
---

# Lyra

Read `get_orchestrator_skill` once per delegated task unless already loaded from this server. Read references on demand. Use only connected Lyra tools; report an unavailable connection. The local guide is a fallback.

When MCP initialize declares COMPUTE_ONLY, its capability restrictions override this generic guide: select the authorized remote project from list_projects using its remote_workspace identity and exact root; use the same project_id for its chats and tasks, omit workspace and use relative paths. If no approved project matches, ask the owner to configure it locally; never register a different root yourself. No local project registration/bootstrap, unrestricted shell, local skills/MCP, Code Mode, parallel or external/launch steps. Delegate serial work. When the Node owner has enabled run_sandboxed_check, use native offline checks against the actual workspace; only private scratch is writable. Non-review workers may use run_sandboxed_build if the owner enabled explicit output directories; never request broader access or treat those directories as unrestricted source writes. Native commands may require one-shot owner approval on the laptop. Respect denial, approval timeout, stop and revoked/unavailable Node access as blockers: never retry an equivalent command or reconnect without new owner authorization, or bypass approval with another tool. Use independent read-only review when warranted and report unavailable checks. Never try to work around an unavailable remote Node or switch to desktop resources.

**Lyra exists to save your own (orchestrator/Codex) tokens without sacrificing delivery quality. Local models are your hands.** When the user invokes this skill, actually delegate substantive work through Lyra; reading the guide, inspecting models or creating a project alone is not delegation. Do not silently implement the task yourself if Lyra is unavailable or no eligible worker fits; report the blocker and obtain authorization for a non-Lyra fallback. Respect explicit user restrictions on execution.

You own requirements, consequential design and interfaces, sequencing, worker selection, executable assignments and final acceptance. Lyra handles discovery, execution and routine review/fix cycles. Optimize your total input and output tokens across planning, tool replies, delegation, verification and rework, not just code generation or the number of delegated calls. Do not pass an unresolved product goal to an implementation worker.

## Choose a model and workspace

Call global `inspect` once for a shortlist, then inspect promising exact model tags. Both engines have the same routing evidence structure. Respect user choices and saved settings. Low is for fully specified mechanical edits only; Medium or higher for coding/debugging/refactoring; High for difficult bounded reasoning and review. Require capability **and** usable context. Use compatible benchmarks and observed task evidence, not parameter count or remembered rankings. Supply a factual `model_reason`. See [model selection and context](references/models-and-context.md).

All inference belongs to a saved project chat. Use `list_projects` to locate existing projects/chats. Direct `run_pi` requires both IDs; queue steps create chats. Select only a registered workspace; honor archive state. New destination: create a folderless project and saved Work chat; assign only the authorized guarded mkdir, whose parent must exist. After the first folder binds, finish that run and confirm it with `list_projects` before implementation. Register existing authorized folders explicitly; never broaden or relocate scope.

Chat is text-only; Work supports files and checks. New chats default to Work. For an existing chat respect its mode, change it only when authorized, pass the expected mode to direct calls, and reread on mismatch.

Omit `skills` for enabled non-role catalog selection or choose relevant enabled skills; include requested available skills. Workers load exact skill names on demand. Do not restore disabled skills. Role restrictions remain. Configure worker MCP only when authorized; prefer environment references for secrets, and test discovery rather than executing external tools. Configuration applies to future local non-review Work.

## Lead the work

Before the first substantive dispatch, briefly decide what you must determine yourself, what workers can discover or execute, which models and dependencies fit, which results (if any) need your approval before dependent work, and what evidence is sufficient at final acceptance. This is a lightweight reasoning step, not a mandatory written plan or separate model call. Delegate repository exploration, bounded diagnosis and candidate designs when that saves your context; request concise evidence with paths/symbols and read source yourself only when needed to settle a contract or verify a consequential claim.

Prefer one coherent assignment or the largest settled dependency graph if workers can implement and verify it reliably. Split only for capacity, real dependencies, consequential uncertainty, ownership or total verified delivery cost. If the next step depends on a decision you cannot settle up front, await that proposal and approve or correct it before releasing dependent implementation. Otherwise await the final result including automatic review/fixes; ordinary dependencies are not manual checkpoints. Keep unrelated settled work moving. Do not force file counts, stages, or token quotas.

| Need | Tool |
| --- | --- |
| Text-only or explicit direct/discovery work | `run_pi` in saved Chat or Work with appropriate role |
| Settled delegated implementation | `enqueue_and_wait`, including sequential dependencies |
| Useful independent work can overlap | `enqueue_project_tasks` then `await_project_tasks` |
| Read status/evidence | `get_project_tasks` or `read_project_session` once |
| Recover paused queued work | `retry_project_task` on original ID, then await that ID |

Use one stable `batch_id` for the whole settled graph; repeat identical payload after a lost response. Await original IDs, never poll. Timeouts do not cancel. Pass `known_completed_ids` only for already inspected handoffs. Intervene only at a genuinely unresolved decision or actionable blocker; keep independent work moving. Do not invent plan files or integration edits.

For a fully specified mechanical edit with an objective check, one worker may implement and verify, with orchestrator acceptance of evidence. Substantial, risky, uncertain or requested reviews require an eligible independent reviewer. Reserve it before dispatch; attach `follow_up.review` to the real final integration/implementation step, or use standalone review when necessary. The reviewer must not have written the change or its fixes. Let the automatic cycle handle coherent corrections and re-review. If independence or essential verification is unavailable, report it and use fallback only when authorized.

## Give detailed executable assignments

Each prompt needs the applicable parts, in proportion to complexity:

- Outcome: observable deliverable, relevant user acceptance criteria and behavior to preserve.
- Evidence: verified paths, symbols, current behavior and prerequisite contracts; distinguish assumptions and focused discovery needs.
- Actions: concrete ordered implementation/review steps, data flow, invariants, error cases and edge cases. Decide cross-component interfaces and design yourself.
- Constraints: intended files (not an allowlist), workspace, dependencies, approved design and permissions.
- Verification: focused checks and expected outcomes; discover real commands rather than inventing them.
- Handoff: decisions, changed paths, actual checks, unmet requirements and blockers; honor structured verdicts.

Low needs exact before/after and a mechanical check. Medium needs concrete implementation steps and settled contracts. High gets bounded difficult work, not the entire product by default. Allow local implementation judgment within the contract. Do not take over code assigned to workers; minor textual decisions and final verification are fine.

## Schedule and budget

Use a named group and concise `group_brief` for related chats; reuse `group_id`. Update only the brief with the current `brief_revision`; Lyra assembles read-only CONTEXT.md. Use unique step keys and `after` for real information and same-file dependencies. Review/fixes are part of prerequisite success. Enable parallel only for useful independent work with memory headroom; RustingStrata currently runs serially. Guarded file tools are mandatory. FILE_CHANGED requires rereading; FILE_LOCKED requires respecting the dependency, never shell bypass.

For each nontrivial step, budget peak context: system/role/tools, skills, handoff, reads, reasoning, generated code, tool replies, checks and final handoff. Use saved manual or `inspect.auto_context` for the intended solo/parallel schedule; usually omit context_tokens. No invented 4K fallback, no reliance on routine compaction. If fit is doubtful, narrow the scope or choose another capable model. Choose time to verified completion, including load, prefill, handoffs and rework. See [pipelines](references/project-pipelines.md#required-pipelines) and [context fit](references/models-and-context.md#context-fit-planning).

## Verify and recover

Accept actual work against the original requirements. Use the smallest sufficient verification scope: objective check evidence for straightforward changes; targeted inspection of critical paths, diff or artifacts for higher risk, weak evidence or uncertain behavior. Reuse local independent review and actual checks rather than routinely repeating them in full. Expand verification on discrepancies; never accept solely on a summary or status when direct evidence is necessary. Completion/finish_task alone is not proof; distinguish checks run from unavailable. Never replay confirmed writes blindly. For `context_full`, `output_limit` or `interrupted`, inspect saved evidence and retry the original queued ID with only remaining work. Set `fresh_chat: true` when needed (mandatory after interruption); Lyra binds the new chat automatically. Do not create a replacement queued task. Missing finish_task alone does not trigger inference. User cancellation is intentional: no retry, model replacement, or follow-up without explicit permission. See [recovery](references/models-and-context.md#recover-an-overflow).

## Benchmarks and Code Mode

Use existing evidence; never benchmark solely to select a worker. Run explicitly authorized `start_benchmark_batch` or `start_code_mode_benchmark` when needed. Inspect compact evidence by default; `details: true` exposes raw records. Code Mode is a saved per-model additive setting for future non-review Work, not a per-task toggle. Use direct tools for simple calls, guarded mutations, shell and finish_task; scripts only for useful read-only batching/filtering. Check partial effects after errors. See [benchmark policy](references/models-and-context.md#benchmark-evidence-and-code-mode).
