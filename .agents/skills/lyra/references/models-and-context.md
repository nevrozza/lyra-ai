# Model selection and context

## Select and run the model

Follow the main guide's role and capability rules. Global `inspect` returns `inference_models`, `model_intelligence`, `routing_profile`, skills, resource/queue state and `models[exact_tag]` with the same `benchmark_and_settings`, `agent_tools`, `agent_benchmark_scorecard` and `routing_cost` for both providers. Exact inspect adds the effective context, solo/parallel Auto and reasons, memory estimate, Thinking and task quality. Use `details: true` only for full benchmark records or scorecards.

- `agent_tools`: verified means Pi passed; advertised is untested tool metadata, unknown means no evidence. Unsupported or failed is ineligible for Work. Prefer verified. Chat is still available for text generation.
- Context: explicit authorized override, saved `benchmark_and_settings.context_tokens`, then `auto_context.solo_tokens` or `parallel_tokens`. Read the corresponding source/reason. Compare ceiling and memory when known. RustingStrata has no parallel window. A null is unknown/unavailable, not a safe fallback. A manual selection is not evidence of fit. Usually omit context_tokens: Lyra chooses at dispatch. Auto is not persisted as manual. Ollama can estimate unmeasured weights/cache; RS requires verified measured profiles for Auto.
- For memory detail use `inspect({model, details:true})` and the relevant measured profile. Measured points are valid only for matching hardware, weights, settings and identity; speed approval alone does not prove memory fit. Device-wide sampled memory differs from per-runner allocation. Pinned/active memory is not freely reclaimable; queued work may wait. No invented overrides.
- Prefer current resident context, load/prefill costs and measured quality for suitable models. Use `manage_model` only within authorized residency preferences. Respect pins and unrelated work. Do not change descriptions or intelligence roles without authorization.

Use saved Thinking or engine default; keep Thinking directives out of task prompts. Lyra does not accept a configurable `max_output_tokens` or impose a fixed 15-minute normal Pi timeout. Model/context/provider limits, startup, benchmark and command timeouts still apply.

## Context-fit planning

Budget orchestrator and worker contexts separately. Use compact evidence, targeted reads and shared briefs instead of full transcripts. Estimate total cost including checks/rework; never invent exact token savings or sacrifice required verification.

Estimate the **peak** working set before dispatch. Include system/role/tools, selected skills, group brief, predecessor handoffs, source reads, reasoning, generated code and tool arguments, tool replies, rereads, check output and final handoff. Repeated reads/writes may retain several copies. Use known file sizes and observed comparable diagnostics as approximations, never as exact token counts. Leave margin for iteration.

Budget independent review separately for original criteria, diff, source, checks and corrections. Apply the main guide's fit remedies before splitting; scoped reviews and assembled review may be needed for large changes.

## Interpret the result

- `near_limit`, `compacting`, `compacted` describe context pressure/history; check actual outcome.
- `context_full`: inspect `context.context_tokens` from direct structuredContent or queued result; it is Pi's configured window.
- `length`/output_limit: inspect `truncated`, error, usage and `work_progress.diagnostics`. Compare configured/observed context and provider request limits. The hook is not a network capture; length alone does not establish a finite output cap. There is no automatic continuation.
- A normal stop, finish_task or successful mutation does not establish acceptance. `result_save_failed` concerns publication, not inference; do not restart the worker.

## Recover an overflow

| Situation | Direct Pi chat | Queued task |
| --- | --- | --- |
| Useful history and memory for larger window | Inspect the candidate window; run_pi on same IDs with larger context_tokens and compact continuation. | retry_project_task on original task ID with strictly larger context_tokens and compact continuation. |
| Mostly stale history or tight budget | Create a saved chat in same project, give compact verified handoff. | retry_project_task with fresh_chat:true; reuse prior window or specify supported different size. |
| Fresh run still overflows | Narrow remaining assignment or report blocker. | Narrow remaining work in same scope or report blocked dependents; do not repeat unchanged. |

After interruption, inspect current files and saved tool evidence, then explicitly retry original task with fresh_chat:true or cancel. For output_limit continue only remaining work, normally same chat/window; fresh_chat when useful. Preserve original assignment, dependencies, model, role and workflow. Missing/pending tool results are not confirmation; never replay successful writes without checking. User-cancelled work is not recoverable without explicit permission.

Example (illustrative IDs):

```json
{"project_id":12,"project_session_id":34,"fresh_chat":true,"prompt":"Inspect confirmed edits and current files; complete only remaining requirements, checks and handoff."}
```

Await `task_ids:[34]` using original project_session_id; use returned chat_session_id with read_project_session to inspect continuation. Never clone or recreate a queued chat/task. Non-recoverable statuses require addressing the blocker, not manufacturing a duplicate. Compaction costs inference and can omit facts; prefer a compact fresh handoff for separable work.

## Benchmark evidence and Code Mode

Pi compatibility is not coding ability. Compare relevant scenario attempts/verified passes and checks, not pooled assertions. Missing attempts are unknown. Synthetic JavaScript/read-only filtering does not establish general coding or external MCP quality.

Use complete compatible suites, equal intended/observed window, matching identity and prompt revision for recommendations. V4 fixtures with the V5 fresh-preloaded protocol use fixed seeds and saved Thinking. Do not compare older V2/V3 or mismatched environments as controlled measurements. Different Auto windows describe deployment, not equal-window comparisons. Two repeats do not establish statistical confidence. Unknown metrics are not zero.

A/B runs use one selected manual/Auto Solo window. Review is read-only and OFF; native long-context retrieval is separate from Pi A/B, targeting 25/50/75/90% of the working window. Compare fill_verified, actual_percent, observed context, output headroom, checks, prefill/decode, memory and failures. Calibration is bounded (up to three attempts, fill within two percentage points); out-of-band/skipped is not pass. Fenced JSON is accepted if it is one value. Inspect failure_kind/answer_format rather than treating timeout, schema error, exhaustion and wrong answer as identical.

Recommendations require both repeats verified, actual nested calls in ON, consistent cost wins without extra errors. Missing recommendation is not proof of harm. Keep saved Code Mode unless authorized evidence warrants changing it. It applies globally to future local non-review Work for that model; Chat, Review and LAN do not use it. Embedded lyra-code-mode guidance is automatic. Direct guarded writes, shell and finish_task stay direct; use scripts for useful read-only batching/filtering with exact discovered schemas. A failed script can have partial effects. Distinguish code_mode_errors, nested_tool_errors and tool_errors (overlap possible).

Only authorized measurement: start_benchmark_batch with ordered distinct tags, or start_code_mode_benchmark for either engine. Exclusive cold isolation; no unpin/eviction of unrelated raw runners. Quick runs measure 4K, adaptive context and Pi; full adds agent scenarios after Pi passes. Stop at safe boundaries; preserve completed records. Read benchmark_batch in inspect without tight polling. Finished pipeline does not mean all checks passed. For selective repeats use scenarios: file_filter, implement, bug_fix, refactor, mcp_filter, review, long_context. Incompatible context/identity/environment requires fresh suite; unselected compatible results retained. Changed prompt/runtime revision can require a new agent suite without repeating hardware profile.

User-edited get_benchmark_analysis is advisory, revision-bound Markdown for the active routing profile; check stale and corroborate. Save only with explicit authorization and exact current revision. Per-provider benchmark files remain separate.

## Capability profiles and switching costs

Compare relevant scenario capability counts and verified elapsed time under the saved mode, compatible environment and window. Review OFF only. Unknown identities and small samples are weak evidence. RS reports without recorded identity are historical. Never infer intelligence roles from synthetic scores.

`routing_cost` shows resident managed windows, matching identity, 4K load/prefill/decode evidence and optional single-request estimate. Supply expected_input_tokens and expected_output_tokens together only for a justified workload; the estimate exists only at compatible 4K and excludes Pi, tools, review/rework, queue wait and RS restart. A preview is not a reservation. Unknown residency is not unloaded. Prefer warm suitable workers for short tasks without sacrificing correctness or user constraints. Do not invent token counts or apply 4K rates to long-context work.

## Real delegation quality (descriptive only)

Optionally label queued steps `quality:{category,complexity}` based on actual task. Compare category/complexity and sample counts in delegation_quality, not pooled success rates. Technical failures and missing review are excluded from the local review denominator; local review, orchestrator and user assessments are separate. After actual acceptance/rejection use record_delegation_feedback on original root ID, with only observed checks and evidence; use not_comparable for changed requirements/non-attributable evidence. Never impersonate user approval or invoke inference just for statistics. Data is bounded, descriptive, not calibrated probabilities or stable model identity; no automatic role/routing changes.

## Node-local routing evidence

In Lyra Client use `list_execution_nodes`, then `inspect` with the exact node_id to retrieve that node's live model and routing evidence. `inspect` without node_id is a single-PC compatibility path, not aggregated evidence. Compute retains ownership of its Auto settings, intelligence assignments, resource limits and benchmark records. A model identity is the pair (node_id, model ID); never assume equal memory fit or throughput across machines. The client owns project-specific duties and assignment routing, not per-machine settings.

Additional PCs may be connected for inspection while the primary is busy or offline. `execution_enabled:false` is a hard exclusion from task assignment, even if inspection_available is true. Do not select an auxiliary node based on its benchmark alone. All file access and task execution still use the explicitly authorized primary adapter until client-wide scheduling is implemented.

Client graph execution now supports explicitly authorized additional Compute PCs. Check project_ids for the exact local project; inspection availability alone does not grant files. Each node retains its own model selection and resource limits. The initial scheduler reserves one assignment per physical node and project, and paused/unknown work reserves those identities until reconciled.
