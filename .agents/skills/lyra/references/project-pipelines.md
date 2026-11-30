# Project pipelines

## Required pipelines

Prefer one coherent worker that can implement and verify the outcome; split only for context, real dependencies, complexity or execution cost. A fully specified mechanical edit with an objective check needs only that worker and orchestrator acceptance of actual evidence. Substantial/risky/uncertain changes and requested reviews require an independent eligible reviewer. Reserve it before dispatch, choose a context-feasible model that did not implement/fix the changes, and attach follow_up.review to the real final integration/implementation step. If no such worker fits, report the limitation; fallback requires authorization. Do not manufacture an integration edit or review merely to satisfy a pipeline.

## Delegated delivery and exact file paths

Resolve named chats and registered folders with list_projects, verify mode and relevant saved results. Work in the authorized workspace, specify intended files as plain paths in prompts (not an allowlist). For new destinations use the folderless bootstrap in the main guide; never deploy, relocate or overwrite unexpected files without permission. Worker uses guarded writes; checks can use permitted shell commands but never bypass locks or role/scope restrictions. Verify actual directory, exact paths, expected contents and observable outcomes using the smallest sufficient evidence. For low-risk, objectively checked work, accept credible check results and targeted artifact evidence; for consequential changes, inspect critical paths/diffs or outputs independently. Use local review evidence rather than repeating an entire review by default. Expand inspection when evidence is missing, inconsistent, untrustworthy or insufficient for the risk. If missing/misnamed/failed, prescribe a focused correction and repeat required review. Report checks actually run and blockers.

## Split work on a single file

A single file can need ordered passes when context requires it. Give the first worker a concrete complete slice and the next an explicit dependency on its result; never allow parallel mutations of the same file. Each prompt states exact section, integration contract, preserved content and focused check. No quota on files or chats.

### Worked example with one self-contained landing page

If one worker fits, give it the approved semantic structure, visual tokens/layout, responsive rules, interaction details and verification requirements in one prompt. If not, assign a coherent skeleton/section pass, then ordered style/interaction passes with explicit anchors and shared contracts. Final real integration verifies the requested page as a whole; attach independent review when warranted. Do not split by template or invent a design approval gate.

## Planning and checkpoints

Before dispatch, decide the delegation and acceptance strategy in proportion to the task. Ground observable requirements, relevant facts and risk. Delegate focused discovery when cheaper than inspecting the repository yourself: ask for verified paths/symbols, findings, uncertainties and a concise recommendation rather than raw file dumps. Settle consequential interfaces yourself, prefer vertical slices over arbitrary layers and budget each worker and reviewer using [context-fit planning](models-and-context.md#context-fit-planning).

Choose a manual checkpoint only when its result could materially change the plan or when the user explicitly requires approval. Examples: an unresolved visual direction or architecture, a diagnosis that changes the repair strategy, or an irreversible/high-impact decision. A known bug, settled feature or ordinary refactor normally needs no intermediate orchestrator approval. Submit the largest settled graph; use queue dependencies for routine handoffs, integration, checks and review/fix cycles. Do not wait between settled stages just to read their outputs.

## Plan and submit

Use the main guide's technical specification checklist. Group related multi-chat work with group_name/group_brief; reuse group_id. Each step has a unique key, name, model, role, prompt, factual model_reason and actual after dependencies. Use after for information flow, artifacts and same-file writers, not merely file overlap. Set parallel:true only for independent steps with resource headroom. Inspect parallel_project_tasks and parallel_project_models; RustingStrata serializes its workers. Lyra acquires locks at mutation time; no write_paths allowlist. Include relevant optional skills, not every possible skill.

### Calibrated task briefs

Low: exact replacement, verified location, no reasoning or implementation, focused objective check. Medium: settled interface, specific files/symbols, ordered implementation, invariants, errors/edge cases, check and handoff. High: bounded difficult design/implementation/review with original criteria and concrete evidence; permit justified local decisions. The orchestrator decides cross-component design and supplies precise technical steps. Do not pass a vague user request or micromanage each tool call. Use measured capability and peak context to decide whether several coupled files belong together.

### Example batch

Replace model placeholders with exact inspected catalog tags and choose the project's actual ID and file paths. The following is the usual batch payload: pass it inside `batch` to `enqueue_and_wait` (with a unique stable `batch_id`), or directly to `enqueue_project_tasks` only when you need to overlap independent work.

```json
{
  "project_id": 12,
  "batch_id": "status-feature-v1",
  "tasks": [
    {
      "key": "api",
      "name": "Implement the agreed API",
      "role": "implement",
      "model": "<worker-tag>",
      "prompt": "Goal: expose GET /status as JSON {ready: boolean}. Inspect src/api.rs and the existing routing/state access first; use the established framework and state source, not a new readiness flag. Register the endpoint and serialize the current boolean. Preserve existing routes and error handling; avoid unrelated edits. Acceptance: both ready=true and ready=false serialize as booleans; add focused coverage using the project test conventions. Run the relevant checks and report route, state source, changed paths, actual results and blockers."
    },
    {
      "key": "client",
      "name": "Fix status rendering",
      "role": "implement",
      "model": "<worker-tag>",
      "prompt": "Goal: render readiness from GET /status returning JSON {ready: boolean}. Inspect web/status.js, its callers and existing status UI. Reuse the current fetch/render flow; handle both boolean values, failed HTTP requests and malformed responses without showing false success. Preserve unrelated controls and markup. Acceptance: both values render correctly and an error is distinguishable from ready. Add or run focused checks using existing conventions. Report changed paths, behavior, checks and blockers.",
      "after": [
        "api"
      ],
      "follow_up": {
        "review": {
          "model": "<review-tag>",
          "prompt": "Review the assembled API and UI against the agreed GET /status contract. Inspect the full relevant diff, including new files; verify routing, true/false serialization, client handling of both booleans, error/malformed-response behavior and preserved existing behavior. Run the standard applicable build and relevant tests. Stay read-only. For each confirmed blocker, specify exact evidence/location, correction steps, preserved contracts, focused acceptance checks and suitable fix model. Report actual check results and blockers; do not claim pass if required checks cannot run."
        }
      }
    }
  ]
}
```

The example assumes the response contract is settled. The API and client steps are submitted together, with the client as the final real integration step and the independent reviewer attached. Lyra runs the review and any necessary fixes before the wait returns. Choose an eligible reviewer tag distinct from the implementation tags. If client and API can truly overlap, add a real integration/check step depending on both and attach the review there.

## Example: context-limited website implementation

Settle visual contract and acceptance criteria first; only use a discovery/design checkpoint if consequential choices remain. Assign coherent sections with exact semantic structure, approved design tokens, responsive behavior and interactions. If a single worker cannot fit, use real dependencies between section and integration steps; order shared-file writes. Attach review to the actual assembled page. Do not force separate files if the user requests one; do not reserve High for routine work if it is the only eligible reviewer.

## Review and fix

When independent review is warranted, attach follow_up.review to the real last implementation/integration step. Lyra checks the assembled diff, schedules coherent correction assignments, and repeats review up to three rounds. Review must be read-only and inspect original criteria, relevant diff/source, tests and actual checks; a completion flag does not imply pass.

For each confirmed blocker use location, issue, instructions (verified code pointers, concrete steps, constraints, edge cases), check, exact eligible model and after in the requested JSON verdict. Keep report within the advertised byte limits. Group tightly coupled defects if one worker can implement and verify them within context; separate only for real dependencies or capacity. Order shared-file fixes via after; independent ones may overlap. The fix limit counts assignments, not symptoms. If no fix slots or eligible model remain, still review the result and report unresolved issues, not invented model tags. Never downgrade for memory or let the independent reviewer implement fixes. In standalone review the orchestrator translates findings into equivalent detailed worker assignments and coordinates re-review.

## Large tasks and group cycles

Use coherent groups when the full change cannot fit in one worker or reviewer. Implement leaves with real dependencies; attach review to the real integration step for each substantial group. Consumers depend on that integration task including automatic follow-ups. Final integration/check depends on the group results and verifies cross-component contracts and all original requirements; use assembled independent review where warranted. If no actual integration edit exists, a standalone review is appropriate. A batch accepts up to 16 steps and 16 direct dependencies per step; larger graphs use prior task IDs across batches. Do not invent ceremony. Keep independent branches moving after a localized blocker.

## External steps

Use `external: true` when a user-authorized external tool must perform a step, such as producing an image for integration. The orchestrator runs the tool after the step's prerequisites succeed. Order its writes relative to any local writers and make its consumers depend on the external step. Save outputs inside the step's primary folder. Call `complete_project_step` with its original ID, outcome, summary, and relative artifact paths on success. Lyra supplies those paths to dependent local tasks.

## Follow the queue

Prefer one `enqueue_and_wait` with `batch` containing the entire settled graph (including its review/fix configuration) and a stable `batch_id`. Use `enqueue_project_tasks` only when independent useful work can overlap or you must submit without waiting; then call `await_project_tasks` with the returned task IDs. Do not use `get_project_tasks` in a polling loop.

The server waits asynchronously for queue changes, follows automatic review/fix rounds and unresolved prerequisites, and returns `reason`, `task_ids`, compact `tasks`, and any `attention` entries. Use the returned IDs as the task scope. On subsequent awaits, pass `known_completed_ids` for completed handoffs you have already read; failures and pauses are never suppressed. The default server wait is 3300 seconds; configure Codex's MCP timeout to 3600 seconds (see the repository README). Do not shorten waits merely to watch progress; the dashboard shows it.

- `completed`: all requested tasks and automatic follow-ups completed; inspect the assembled result for final acceptance, or resolve the specific decision for which this batch was deliberately bounded. Do not insert a new review merely because the batch returned.
- `attention_required`: handle the listed paused, failed, cancelled or interrupted task, or run the ready external step with its returned prompt and complete it using `complete_project_step`. Do not await the unchanged blocked scope repeatedly. Independent tasks may continue; await their IDs separately if needed.
- `timeout`: work may still be running; await the same IDs again, omitting already-read completed results. If the MCP transport lost the combined response before IDs arrived, repeat exactly the same batch ID and payload, or recover IDs with a one-off inspection. Never create a second batch as a timeout recovery.
- `stopped`: the Lyra service is stopping; do not assume success or restart tasks automatically.

User command approvals still happen in the dashboard. Manual checkpoints are exceptional: pause only a branch needing an unresolved consequential decision or actionable attention. Do not interrupt a settled dependency graph for routine checks or findings. Read a specific blocked or failed step and its evidence before deciding recovery.

- `queued` or `running` means the task is pending. Respect tool and shell approvals.
- `context_full`, `output_limit` or `interrupted` means the step can be recovered and dependent work is waiting. Use `retry_project_task` on the original queued task ID for recovery; set `fresh_chat: true` to let Lyra create and bind a fresh continuation (mandatory after interruption). Never copy the chat or enqueue a duplicate recovery task. Inspect current files and saved tool outcomes first, then await the original ID, or cancel when appropriate. Use the [context recovery procedure](models-and-context.md#recover-an-overflow).
- Use `cancel_project_task` for an authorized cancellation of a queued or context-paused task. A running task can be stopped from its dashboard chat.
- Validate completed results against the goal. Record verification, changed files, and any remaining blockers in the user's language.

### Intentional user cancellation

Treat `cancelled_by_user` in a Pi result or queue result, and a saved user-stop notice, as a stop instruction. Do not automatically retry, re-enqueue, switch models, or create follow-up reviews/fixes for that work. A later explicit user request may resume it. Other independent tasks are not implicitly cancelled.

## Shared group handoff (CONTEXT.md)

A group brief carries shared goal, constraints, interfaces and acceptance criteria; individual prompts carry task details. get_group_context returns generated Markdown, brief and brief_revision; set_group_context updates only the brief using that revision. Re-read on conflict, preserve concurrent worker results.

Declare all information dependencies with after, including design-only steps. Queue results and external artifact paths are committed before dependents start. Queued workers get bounded excerpts of explicit/transitive prerequisites and relevant completed workflow stages; other non-archived group results remain in generated read-only CONTEXT.md. Ordinary group chats receive a bounded group excerpt. Source line ranges and omission markers identify shortened sections. Work agents can read missing relevant ranges using offset/limit; Chat agents must ask when details are missing. A saved incomplete result cannot be recovered by rereading the snapshot. Do not create or edit CONTEXT.md manually. The snapshot is dispatch-time, not a live stream. Lyra may promote one compatible warm serial step without changing dependencies or models.

Workers report decisions, paths, checks and blockers; orchestrator reads handoffs at final acceptance or an actionable checkpoint. Failed/partial results are not proof. A queue task with `stop_reason: file_conflict` is blocked, not completed. Re-read current files, inspect the worker's final report and the conflicting task, and schedule only the remaining necessary work after its prerequisites. A resolved conflict does not block the task. Do not use shell to force a change.


## Orchestrator-led checkpoints

This is an exception to autonomous execution, not the standard pipeline. Use the existing queue, group context and brief revision APIs; `after` waits for attached automatic review/fix cycles but does not constitute approval of an unresolved design. Plan the decision boundary before dispatch when foreseeable, and pause only the dependent branch when a consequential decision genuinely cannot be settled up front or an unexpected contract-changing blocker arises. Keep unrelated settled work queued. Read only the evidence needed to make that decision, then release the remaining settled graph; do not make a checkpoint a second full implementation or review.

For such an unsettled design/architecture or other consequential decision:
1. Create the group and its shared user requirements. Enqueue only the discovery/design step(s). Require a concrete, inspectable text proposal and evidence, not an implementation.
2. Use enqueue_and_wait or await_project_tasks on the returned IDs. Inspect the returned handoff; use get_group_context or read_project_session only when necessary for missing context/evidence. A Completed status alone does not prove that the proposal or actual work meets the acceptance criteria. Inspect finish_task confirmation and the actual result yourself. Lyra does not send a follow-up prompt to obtain a missing confirmation.
3. Personally evaluate whether it meets the original goal, has a coherent idea and is feasible. Accept it, make minor textual corrections yourself, or delegate a substantial revision with targeted feedback. Stay within the user's permission; do not edit implementation code when workers are meant to execute it. No extra model run for a small decision you can settle yourself.
4. Persist the approved contract in the shared group brief using its current revision, preserving requirements and stating which earlier candidate it supersedes. Then submit the entire remaining settled implementation/integration graph with the approved contract, precise execution plans and automatic review/fix configuration; use after for the actual prerequisite IDs. If a prior text proposal is inadequate, do not schedule its implementation.
5. Let the local review/fix loop handle routine technical checks and settled corrections without intervention. Inspect the returned implementation handoffs and assembled result at completion; intervene only if a blocker or contract-changing correction requires it. Personally assess the final result against the user's goal, not merely the review JSON.

For example, a proposed exhibition landing design might specify palette, hierarchy, grid, hero artwork, and mobile treatment. The orchestrator can reject a generic corporate hero, choose an editorial composition, correct the hierarchy and approve a coherent visual contract in CONTEXT.md. Only then should a new chat receive a precise implementation plan (semantic structure, approved visual tokens and layout, anchor behavior, responsive rules, and concrete verification). If a larger conceptual rework is needed, ask the designer for that revision before implementation. This does not authorize writing the implementation instead of the worker.

Do not make ordinary work pass through this process. Both independent and sequential settled tasks belong in one autonomous graph. A manual decision boundary, not a task count, determines when another orchestrator submission is necessary. A task that returns task_incomplete/task_blocked does not release its dependents. Inspect it before deciding on recovery; never override user cancellation.

