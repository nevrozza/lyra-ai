# Client project pipelines

Client owns the project and its conversation graph. The orchestrator owns design, task decomposition, dependencies, node/model choice and acceptance. The scheduler does not choose substitute nodes.

## Register and inspect

Use the exact authorized local directory with register_project; create:true only for a new missing directory under an existing parent. Existing unregistered directories require owner confirmation. Keep stable client_project_id. Verify project eligibility, duties, parallel_allowed and schedule using list_projects, list_execution_nodes and inspect(node_id). No implicit grant on registration or pairing. Open WebUI requires Chat + Work project permission and a verified exact Work model; Chat-only is not an executor. External API grants authorize data egress, not native commands. Duties do not grant any access.

## Submit a settled graph

The following is a schema example, not real project or model IDs. Replace every placeholder with current discovered values.

```json
{
  "client_project_id": "PROJECT_ID",
  "batch_id": "feature-implementation-and-review",
  "parallel": true,
  "tasks": [
    {
      "key": "left",
      "node_id": "NODE_A",
      "model": "MODEL_A",
      "name": "Implement independent component A",
      "role": "implement",
      "prompt": "Precise contract, files, behavior, edge cases and checks",
      "model_reason": "Observed suitability and context"
    },
    {
      "key": "right",
      "node_id": "NODE_B",
      "model": "MODEL_B",
      "name": "Implement independent component B",
      "role": "implement",
      "prompt": "Independent contract and disjoint file changes",
      "model_reason": "Observed suitability and capacity"
    },
    {
      "key": "review",
      "node_id": "NODE_C",
      "model": "MODEL_C",
      "name": "Independent review",
      "role": "review",
      "after": ["left", "right"],
      "prompt": "Read-only verification against original criteria and actual changes; report actionable blockers",
      "model_reason": "Independent author and sufficient context"
    }
  ]
}
```

Set parallel:true only for independent branches on distinct eligible nodes and when project parallel_allowed is true. Every overlapping graph must opt in. Default false is serial. Actual after dependencies must refer to earlier keys; integration waits for its real prerequisites, not arbitrary stages. At most 16 assignments per graph. Each graph becomes a visible group with worker chats. Await the original project and batch IDs. Use one graph when possible rather than sequential round trips. Do not invent separate host group IDs, shared host CONTEXT.md, per-task context_tokens, automatic follow_up, write_paths, or skills selectors not present in the Client schema.

## Workers and evidence

Specify concrete outcomes, preserved behavior, verified paths or focused discovery, shared interfaces, ordered work, constraints, edge cases and observable checks. Low requires exact mechanical instructions, Medium a settled contract, High a bounded difficult problem. A worker must read current contents before generating edits, list the parent for creation and use prepare_write separately if advertised. Respect locks and version changes. Native checks are Client-side, offline/read-only workspace with private scratch and individual owner approval, only when supported and enabled. API/WebUI have no native checks. MCP tool calls require actual owner permissions. Don't infer tests passed from a summary.

Independent review follows actual final implementation; it must not write. If blockers remain after known results, submit explicit fix and re-review assignments with current evidence. For an uncertain result do not create a replacement graph. Inspect current files, saved receipts and ask the owner to resolve it. For user cancellation do not retry. A timeout only ends the wait, so await the original graph again if appropriate. Use cancel_client_task only for undispatched assignments. Client has no host retry/reconcile API.

## Acceptance

Inspect the critical changes and actual authorized checks proportionate to risk. Report files changed, behavior verified, checks not run and blockers. The orchestrator owns acceptance even when every worker reports success.
