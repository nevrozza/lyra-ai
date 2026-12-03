# Project pipelines

## Required pipelines

Use the main guide's planning, assignment and acceptance rules. This reference adds queue mechanics, structured examples and exception handling. The normal pipeline is one coherent worker or a settled dependency graph; independent review is attached to the real final step when required.

## Delegated delivery and exact file paths

Specify the authorized project and intended paths (not a write allowlist). Verify the actual destination, names, contents and observable outcome with evidence proportionate to risk. Expand inspection only when evidence is inadequate or inconsistent. Use the main guide's mode-specific project registration: paired clients use the exact Codex directory through register_project (create:true for a missing directory with an existing parent, otherwise register an existing directory); only ordinary local Lyra uses folderless bootstrap.

## Split work on a single file

If one worker cannot fit the whole file, give successive workers complete slices with exact section anchors, shared contracts and explicit after dependencies. Never schedule parallel writes to that file. For a landing page, include semantic structure, approved design tokens, responsive behavior and interactions; one assignment is preferable when it fits.

## Plan and submit

Use the main guide's technical specification checklist. Group related multi-chat work with group_name/group_brief; reuse group_id. Each step has a unique key, name, model, role, prompt, factual model_reason and actual after dependencies. Use after for information flow, artifacts and same-file writers, not merely file overlap. Read project node_duties and execution_nodes before choosing a node_id. Choose only actual registered executors. The orchestrator decides which independent branches can overlap across nodes and within one node; Lyra must still enforce runtime capacity and file safety. Lyra Client can execute independent assignments across explicitly granted paired Compute nodes in the same project when list_projects reports parallel_allowed:true and each overlapping graph opts in with top-level parallel:true. Graph default false is serial per project. The project owner can disable parallel graphs in Client settings once the queue is settled. Do not bypass this setting. There is still one assignment per node; unresolved or paused results block new assignments to that project, not already admitted sessions. If multiple original tasks require recovery, resume only one at a time after inspecting their status; exclusive workspace admission protects recovery. Legacy sessions remain exclusive unless admitted by a running parallel assignment on that node. Prefer the Client queue for new work. Agree interfaces and use explicit after dependencies for integration, same-file writers and final review. In ordinary standalone mode set parallel:true only for independent Ollama steps with resource headroom; compute-only always uses serial steps. Future API limits are distinct from GPU memory and do not imply workspace access. Inspect parallel_project_tasks and parallel_project_models; RustingStrata serializes its workers. Lyra reserves exact files during prepare_write (if advertised), or at first mutation. No write_paths allowlist. Workers first read the latest relevant lines (full read for replacement), or inspect the parent for creation, then call prepare_write separately before generating payloads. Wait for success; on FILE_LOCKED work elsewhere or report the dependency; on FILE_CHANGED reread and reconcile a minimal patch, never replay a stale replacement. Include relevant optional skills, not every possible skill.

### Calibrated task briefs

Apply the main guide's checklist and role levels. Give verified paths, contracts, concrete actions and checks; avoid both vague product goals and tool-call micromanagement.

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

## Review and fix

Automatic review schedules coherent corrections and re-reviews the assembled result (up to three rounds). Carry original criteria and user execution restrictions through each round; a completion flag is not a pass.

For each confirmed blocker use location, issue, instructions (verified code pointers, concrete steps, constraints, edge cases), check, exact eligible model and after in the requested JSON verdict. Keep report within the advertised byte limits. Group tightly coupled defects if one worker can implement and verify them within context; separate only for real dependencies or capacity. Order shared-file fixes via after; independent ones may overlap. The fix limit counts assignments, not symptoms. If no fix slots or eligible model remain, still review the result and report unresolved issues, not invented model tags. Never downgrade for memory or let the independent reviewer implement fixes. In standalone review the orchestrator translates findings into equivalent detailed worker assignments and coordinates re-review.

## Large tasks and group cycles

Use coherent groups when the full change cannot fit in one worker or reviewer. Implement leaves with real dependencies; attach review to the real integration step for each substantial group. Consumers depend on that integration task including automatic follow-ups. Final integration/check depends on the group results and verifies cross-component contracts and all original requirements; use assembled independent review where warranted. If no actual integration edit exists, a standalone review is appropriate. A batch accepts up to 16 steps and 16 direct dependencies per step; larger graphs use prior task IDs across batches. Do not invent ceremony. Keep independent branches moving after a localized blocker.

## External steps

Ordinary local Lyra only: use `external: true` when a user-authorized external tool must perform a step, such as producing an image for integration. The orchestrator runs the tool after the step's prerequisites succeed. Order its writes relative to any local writers and make its consumers depend on the external step. Save outputs inside the step's primary folder. Call `complete_project_step` with its original ID, outcome, summary, and relative artifact paths on success. Lyra supplies those paths to dependent local tasks.

## Follow the queue

When Client advertises `enqueue_client_tasks`, use that tool for new bounded graphs, with stable `client_project_id`, `batch_id` and explicit `node_id` per assignment. Follow with `await_client_tasks` for the same project and batch. Failed/cancelled prerequisites block dependent assignments even while nodes are offline; independent tasks may continue. Unknown or paused assignments reserve their node and block new admissions to their project until their original receipt is reconciled via `reconcile_client_task`; never submit a replacement graph to recover unknown mutations. Legacy numeric groups and existing host tasks remain on the host tools below until migrated.

For standalone Compute or the remaining legacy workflows, prefer one `enqueue_and_wait` with `batch` containing the entire settled graph (including its review/fix configuration) and a stable `batch_id`. Use `enqueue_project_tasks` only when independent useful work can overlap or you must submit without waiting; then call `await_project_tasks` with the returned task IDs. Do not use `get_project_tasks` in a polling loop.

The server follows dependencies and automatic review/fix rounds, returning `reason`, `task_ids`, compact `tasks` and `attention`. Use original IDs and `known_completed_ids` only for inspected completed handoffs. Default wait: 3300 seconds; MCP timeout: 3600 seconds (README). Do not shorten waits just to watch progress.

- `completed`: all requested tasks and automatic follow-ups completed; inspect the assembled result for final acceptance, or resolve the specific decision for which this batch was deliberately bounded. Do not insert a new review merely because the batch returned.
- `attention_required`: resolve the indicated blocker or complete a ready authorized external step. `result_save_failed` means execution ended but publication failed: resolve storage; do not retry inference. Independent tasks may continue; await their IDs separately. Do not repeatedly await an unchanged blocked scope.
- `timeout`: work may still be running; await the same IDs again, omitting already-read completed results. If the MCP transport lost the combined response before IDs arrived, repeat exactly the same batch ID and payload, or recover IDs with a one-off inspection. Never create a second batch as a timeout recovery.
- `stopped`: the Lyra service is stopping; do not assume success or restart tasks automatically.

User command approvals happen in the ordinary Dashboard or the paired Lyra Client on the workspace device. Use [context recovery](models-and-context.md#recover-an-overflow) for paused or interrupted steps; inspect evidence first. Cancel queued/paused work with `cancel_project_task` when authorized; stop running work from its Dashboard chat. Report actual acceptance evidence and remaining blockers.

### Intentional user cancellation

Treat `cancelled_by_user` in a Pi result or queue result, and a saved user-stop notice, as a stop instruction. Do not automatically retry, re-enqueue, switch models, or create follow-up reviews/fixes for that work. A later explicit user request may resume it. Other independent tasks are not implicitly cancelled.

## Shared group handoff (CONTEXT.md)

A group brief carries shared goal, constraints, interfaces and acceptance criteria; individual prompts carry task details. get_group_context returns generated Markdown, brief and brief_revision; set_group_context updates only the brief using that revision. Re-read on conflict, preserve concurrent worker results.

Declare all information dependencies with after, including design-only steps. Queue results and external artifact paths are committed before dependents start. Queued workers get bounded excerpts of explicit/transitive prerequisites and relevant completed workflow stages; other non-archived group results remain in generated read-only CONTEXT.md. Ordinary group chats receive a bounded group excerpt. Source line ranges and omission markers identify shortened sections. Work agents can read missing relevant ranges using offset/limit; Chat agents must ask when details are missing. A saved incomplete result cannot be recovered by rereading the snapshot. Do not create or edit CONTEXT.md manually. The snapshot is dispatch-time, not a live stream. Lyra may promote one compatible warm serial step without changing dependencies or models.

Workers report decisions, paths, checks and blockers; orchestrator reads handoffs at final acceptance or an actionable checkpoint. Failed/partial results are not proof. A queue task with `stop_reason: file_conflict` is blocked, not completed. Re-read current files, inspect the worker's final report and the conflicting task, and schedule only the remaining necessary work after its prerequisites. A resolved conflict does not block the task. Do not use shell to force a change.


## Orchestrator-led checkpoints

For genuinely unresolved consequential decisions (or explicit approval requirements), pause only the dependent branch:

1. Submit discovery/design with concrete inspectable proposal, evidence and shared requirements.
2. Await original IDs and inspect the handoff; fetch specific missing evidence only. No extra inference for missing finish_task alone.
3. Accept, make minor textual corrections, or delegate substantive revision with precise feedback. Do not implement an unapproved proposal or take over worker implementation.
4. Save the approved contract in the group brief with its current revision and mark superseded decisions. Submit the remaining settled graph with actual prerequisites and review configuration.
5. Let automatic checks and corrections proceed; intervene only for blockers or contract changes. Accept the assembled result against original criteria.


Example: for an unresolved landing-page design, decide palette, hierarchy, grid, hero and mobile treatment from a proposal. Persist the approved visual contract before assigning the implementation. For a settled design, skip this checkpoint entirely.

An incomplete/blocked task does not release dependents. Do not override cancellation or create duplicate tasks to bypass a blocker.

## Client-owned graphs

When available, enqueue_client_tasks persists a graph on the Client before dispatch. It uses client_project_id, batch_id, explicit node_id and model, and ordered after keys. await_client_tasks returns client IDs, original remote IDs and compact handoffs. The current dispatcher executes one task at a time on the primary Compute, passes bounded predecessor handoffs, and never redispatches unknown outcomes. For unknown/attention use reconcile_client_task to read the original receipt/result; missing receipts are not permission to replay. Legacy group and session workflows remain separate until migration.

Multiple Compute adapters are now eligible when the owner grants the exact project and its manifest is synchronized. Graph tasks in different projects on different PCs can overlap. Same-project execution remains exclusive (including review), protected by a project-scoped OS file lock held until the guarded worker exits. The primary's legacy numeric chat/task calls remain separate; they cannot bypass the guarded workspace lock. Do not retry denied or uncertain operations. Future work: finer file scopes, unified chats and per-node concurrency, API adapters, temporary node orchestration mode.
