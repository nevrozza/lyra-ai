# Model selection and context

## Evidence and capability

Use list_execution_nodes and inspect with the exact node_id. Each Compute owns its Ollama/RustingStrata settings, routing profile, Low/Medium/High assignments, benchmarks, context preferences and resource admission. Do not copy one node's evidence to another. Model identity is (node_id, exact model ID), not its custom display label. Inspect promising exact tags and use details:true only when raw records are needed. Check current resource/schedule state, context and verified tool capability; advertised or unknown tool support is not proof. Choose suitable models and explain model_reason with observed facts. Do not benchmark or change settings merely to select a worker.

External API inspect returns its catalog/capabilities and configured context, not GPU or benchmark evidence. Open WebUI has separate chat_models and Work models, chat_project_ids and Work project_ids; only execution_enabled and exact Work eligibility permit delegation. Model catalog and tool-calling confirmation persist in Client, but are not proof that the provider is currently responding. WebUI per-model context precedence: saved override > advertised model context > 8192. The fallback is a configured local Pi budget, not evidence of provider limits. Do not mistake output-token limits for context length. API context is its profile setting. No automatic follow-up or per-message context override for any Client target.

## Context-fit planning

Budget peak context including global/role instructions, enabled skills, tool schemas, predecessor handoffs, source reads, reasoning, generated code and tool arguments, tool results, rereads, checks and final handoff. Leave space for iteration. Compare usable context and verified quality; choose a different authorized model, narrow irrelevant reads, run coherent smaller branches or report insufficient context. Do not invent fallback windows for Compute. Saved manual contexts do not prove memory fit. Auto on Compute is a saved routing/context policy, not a Client conversation model name. Respect actual advertised tags and current resource fit. Each Client node runs one Work message; RustingStrata remains serial. Parallelism is across independent eligible nodes.

## Recover and verify

Check actual finish reason, errors, usage, worker confirmation, changed files and saved handoff. A length stop does not prove a fixed output cap. A context_full result means the assigned window was inadequate. Do not replay an unknown mutation, infer success from finish_task alone or silently alter user settings. For known settled outcomes, after inspecting files and remaining work, choose a larger suitable authorized model or a smaller coherent remaining message. For unknown/attention use the Client UI and original conversation to resolve; no replay or replacement conversation. Wait timeout never means cancellation. Honor user cancellation and permission denial.

## Skills and tools

Pi, global AGENTS.md, role skills, enabled custom/built-in skills and MCP connections live on Client. The orchestrator skill is distributed through get_orchestrator_skill. Use the actual worker capabilities; do not assume Compute-side skills, Code Mode or native shell access, or send unsupported skills/context/follow_up fields. Worker MCP servers may have external effects; never enable them or bypass owner approvals. Native checks are authorized Client sandbox checks on Compute-backed Work, not on API/WebUI. Guarded writes and file claims remain mandatory. Review is read-only.
