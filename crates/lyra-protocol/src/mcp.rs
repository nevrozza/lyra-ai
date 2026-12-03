//! Static MCP contract shared by the standalone client and compute dispatcher.
use serde_json::{Value, json};
use crate::orchestrator_skill;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
pub const MAX_AWAIT_SECONDS: u64 = 3300;

pub fn compute_tool(name: &str) -> bool {
    matches!(name, "inspect" | "get_orchestrator_skill" | "list_projects"
        | "create_project_session" | "set_project_session_settings"
        | "get_project_session_mode" | "set_project_session_mode"
        | "read_project_session" | "get_group_context" | "set_group_context"
        | "run_pi" | "enqueue_project_tasks" | "enqueue_and_wait"
        | "await_project_tasks" | "get_project_tasks" | "cancel_project_task"
        | "retry_project_task" | "record_delegation_feedback")
}

/// Static protocol metadata is also available on the workspace client.
/// No compute-side application state is needed to list tools or resources.
pub fn metadata(message: &Value, compute_only: bool, instructions: impl FnOnce() -> String) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let result = match message["method"].as_str()? {
        "initialize" => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return rpc_error(id, -32602, "protocolVersion required");
            };
            json!({
                "protocolVersion": if VERSIONS.contains(&version) { version } else { VERSIONS[0] },
                "serverInfo": {"name": "lyra", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"tools": {}, "resources": {}},
                "instructions": instructions()
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let mut available = tools();
            if compute_only {
                if let Some(items) = available.as_array_mut() {
                    items.retain(|tool| tool["name"].as_str().is_some_and(compute_tool));
                }
            }
            json!({"tools": available})
        },
        "resources/list" => orchestrator_skill::list(),
        "resources/templates/list" => json!({"resourceTemplates": []}),
        "resources/read" => {
            let Some(uri) = params["uri"].as_str() else {
                return rpc_error(id, -32602, "Resource URI required");
            };
            match orchestrator_skill::read(uri) {
                Some(resource) => resource,
                None => return rpc_error(id, -32602, "Unknown Lyra resource"),
            }
        }
        _ => return None,
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn compute_instructions(prefix: &str) -> String {
    format!("{prefix} Select project_id via list_projects. Omit workspace; use relative paths. No desktop shell, local filesystem, MCP, Code Mode, external or parallel steps. No desktop terminal or unrestricted Node shell. Owner-enabled run_sandboxed_check may run native offline read-only checks on the workspace device; run_sandboxed_build, if advertised to a non-review worker, may also write only owner-authorized output directories. The laptop owner may have to approve each native command. Report approval denial, expiration, stop or revoked/unavailable Node access as a blocker; do not resubmit equivalent commands or reconnect automatically without new owner authorization. Report actual checks and restrictions; use independent read-only review. {}", orchestrator_skill::INSTRUCTIONS)
}

/// The paired client serves the same static guide as the local server.
pub fn guide_reply(message: &Value) -> Value {
    let args = message["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
    let result = serde_json::from_value::<orchestrator_skill::Request>(args)
        .map_err(|error| format!("Invalid arguments: {error}"))
        .and_then(orchestrator_skill::get);
    let output = match result {
        Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
        Err(text) => json!({"content": [{"type": "text", "text": text}], "isError": true}),
    };
    json!({"jsonrpc":"2.0","id":message["id"],"result":output})
}

pub fn version_supported(version: &str) -> bool { VERSIONS.contains(&version) }

pub fn rpc_error(id: &Value, code: i32, message: &str) -> Option<Value> {
    Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
}

pub fn tools() -> Value {
    let complete_step = json!({
        "name": "complete_project_step",
        "description": "Complete a ready external step and optionally register its output files.",
        "inputSchema": {"type": "object", "properties": {
            "project_id": {"type": "integer", "minimum": 1},
            "project_session_id": {"type": "integer", "minimum": 1},
            "succeeded": {"type": "boolean"},
            "summary": {"type": "string"},
            "artifacts": {"type": "array", "maxItems": 16, "items": {"type": "string"}, "description": "Produced files relative to the primary folder."}
        }, "required": ["project_id", "project_session_id", "succeeded", "summary"], "additionalProperties": false}
    });
    let stage = json!({
        "type": "object",
        "properties": {"model": {"type": "string"}, "prompt": {"type": "string"}},
        "required": ["model", "prompt"],
        "additionalProperties": false
    });
    let follow_up = json!({
        "type": "object",
        "description": "Independent review, fixes, repeat review and optional startup verification. Attach to the real final implementation/integration step for substantial/risky changes or requested review.",
        "properties": {
            "review": stage,
            "launch": stage,
            "max_fixes": {"type": "integer", "minimum": 0, "maximum": 8, "description": "Optional total coherent correction assignment limit across review rounds."}
        },
        "required": ["review"],
        "additionalProperties": false
    });
    let worker_role = json!({"enum": ["implement", "fix", "review"], "description": "Local worker role. Review uses read-only file tools."});
    let mut queue_task = json!({"type": "object", "properties": {
        "name": {"type": "string"}, "prompt": {"type": "string", "description": "Bounded executable assignment: goal, verified code context, concrete actions, scope, dependencies, constraints, checks and handoff. Fit peak working context with headroom; no broad product requests."}, "model": {"type": "string", "description": "Installed exact model ID with sufficient capability AND context. Optional label for an external step."},
        "node_id": {"type":"string","description":"Execution node ID from list_projects.execution_nodes; omit for current default. Do not select an unregistered node or use for external steps."},
        "model_reason": {"type":"string","maxLength":1000,"description":"Optional concise rationale for this assignment based on the current task and current model/context evidence, not past task history."},
        "key": {"type": "string", "description": "Unique key for this task within the batch."},
        "after": {"type": "array", "maxItems": 16, "items": {"anyOf": [{"type": "string"}, {"type": "integer", "minimum": 1}]}, "description": "Earlier task keys in this batch or existing task chat IDs in the same project."},
        "external": {"type": "boolean", "default": false, "description": "Step completed outside Lyra with complete_project_step."},
        "parallel": {"type": "boolean", "default": false, "description": "Allow independent steps to overlap; Lyra locks files on mutation and checks read versions. Declare dependencies via after."},
        "role": worker_role,
        "quality":{"type":"object","description":"Optional task classification for descriptive quality statistics, not a routing instruction.","properties":{"category":{"enum":["mechanical","implementation","bug_fix","refactor","review","other"]},"complexity":{"enum":["trivial","simple","moderate","complex","unknown"]}},"additionalProperties":false},
        "workspace": {"type": "string", "description": "Optional registered project folder to use as the step execution root. Defaults to the first project folder or the project's internal workspace."},
        "skills": {"type": "array", "items": {"type": "string"}, "description": "Optional enabled skill names. Omit for enabled non-role skills; disabled or removed names are rejected."},
        "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Optional manual context window for this task only. Omit to use saved model setting or VRAM-aware Auto at dispatch. Leave parallel false for a solo agent to use the available VRAM."},
        "follow_up": follow_up
    }, "required": ["name", "prompt"], "additionalProperties": false});
    queue_task["properties"]["role"]["default"] = json!("implement");
    let enqueue_schema = json!({"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "batch_id": {"type": "string", "description": "Optional unique ID for this batch. Reuse it only to retry the same submission."},
                "group_id": {"type": "integer", "minimum": 1, "description": "Join an existing task group in this project across batches."},
                "group_name": {"type": "string", "minLength": 1, "maxLength": 120, "description": "Create a group named for the overall task. Mutually exclusive with group_id."},
                "group_brief": {"type": "string", "maxLength": 8000, "description": "Initial shared goal and constraints, saved atomically before any new group task starts. For an existing group use set_group_context instead."},
                "tasks": {"type": "array", "minItems": 1, "maxItems": 16, "items": queue_task}
            }, "required": ["project_id", "tasks"], "additionalProperties": false});
    let mut blocking_batch_schema = enqueue_schema.clone();
    blocking_batch_schema["required"] = json!(["project_id", "batch_id", "tasks"]);
    let await_timeout = json!({"type": "integer", "minimum": 1,
        "maximum": MAX_AWAIT_SECONDS, "default": MAX_AWAIT_SECONDS,
        "description": "Server-side wait limit; use the default with a 3600-second Codex MCP timeout. Expiry does not cancel work."});
    let enqueue_and_wait = json!({
        "name": "enqueue_and_wait",
        "description": "Submit the entire settled graph once and await completion including automatic review/fixes, actionable failure, pause or ready external step. Returns task IDs and compact handoffs. Stable batch_id required; repeat identical payload after lost response.",
        "inputSchema": {"type": "object", "properties": {
            "batch": blocking_batch_schema, "timeout_seconds": await_timeout.clone()
        }, "required": ["batch"], "additionalProperties": false},
        "annotations": {"destructiveHint": false}
    });
    let await_project_tasks = json!({
        "name": "await_project_tasks",
        "description": "Wait on saved task IDs or a group without polling. Includes automatic review/fix rounds and unresolved prerequisites. Returns only on completion, actionable attention, timeout or server stop. Read-only; timeout/disconnect does not cancel tasks. Prefer specific task IDs.",
        "inputSchema": {"type": "object", "properties": {
            "project_id": {"type": "integer", "minimum": 1},
            "task_ids": {"type": "array", "minItems": 1, "items": {"type": "integer", "minimum": 1}},
            "group_id": {"type": "integer", "minimum": 1},
            "timeout_seconds": await_timeout,
            "known_completed_ids": {"type": "array", "items": {"type": "integer", "minimum": 1}, "description": "IDs whose completed handoffs you already read; keep status but omit their result bodies. Never suppress failures."}
        }, "required": ["project_id"], "anyOf": [{"required":["task_ids"]},{"required":["group_id"]}], "additionalProperties": false},
        "annotations": {"readOnlyHint": true}
    });
    let retry_task = json!({
        "name": "retry_project_task",
        "description": "Resume a task paused on context_full, output_limit or interrupted while preserving its task ID and dependencies. Interrupted tasks require fresh_chat=true. Inspect saved tool evidence and continue only remaining work; do not retry user cancellation.",
        "inputSchema": {"type": "object", "properties": {
            "project_id": {"type": "integer", "minimum": 1},
            "project_session_id": {"type": "integer", "minimum": 1, "description": "Original queued task ID."},
            "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Provider-supported context for retry. Same-chat context_full requires a strictly larger window. For output_limit or fresh chat, omit to keep the last window."},
            "fresh_chat": {"type": "boolean", "default": false, "description": "Start a new saved chat with the same task workspace and no previous messages. Required after server interruption. The original task specification is preserved."},
            "prompt": {"type": "string", "minLength": 1, "maxLength": 32000, "description": "Continuation prompt for the retry."}
        }, "required": ["project_id", "project_session_id", "prompt"], "additionalProperties": false}
    });
    let get_session_mode = json!({
        "name": "get_project_session_mode",
        "description": "Read the saved Chat or Work mode of a project chat.",
        "inputSchema": {"type": "object", "properties": {
            "project_id": {"type": "integer", "minimum": 1},
            "project_session_id": {"type": "integer", "minimum": 1}
        }, "required": ["project_id", "project_session_id"], "additionalProperties": false},
        "annotations": {"readOnlyHint": true}
    });
    let set_session_mode = json!({
        "name": "set_project_session_mode",
        "description": "Set the saved Chat or Work mode for subsequent dashboard and MCP messages in a project chat.",
        "inputSchema": {"type": "object", "properties": {
            "project_id": {"type": "integer", "minimum": 1},
            "project_session_id": {"type": "integer", "minimum": 1},
            "mode": {"enum": ["chat", "work"]}
        }, "required": ["project_id", "project_session_id", "mode"], "additionalProperties": false},
        "annotations": {"idempotentHint": true, "destructiveHint": false}
    });
    // Expand each tool independently: one large json! array grows macro recursion
    // with every new tool, even though the individual schemas are small.
    let mut tools = Value::Array(vec![
        json!({
            "name": "list_mcp_servers",
            "description": "List configured MCP servers for local Lyra Work agents. Returns names, transport, enabled state and exposure, never secret values. Enabled does not mean connected. Local mode only.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false},
            "annotations":{"readOnlyHint":true}
        }),
        json!({
            "name": "save_mcp_server",
            "description": "Propose a new disabled MCP connection for owner review in the local Dashboard. Cannot change existing servers or enable any connection. The owner must review and enable it before test or Work. Use environment references for secrets. Does not start a process or connect. Local mode only.",
            "inputSchema": {"type":"object","properties":{
                "name":{"type":"string","pattern":"^[A-Za-z0-9_-]+$"},
                "server":{"type":"object","properties":{
                    "type":{"enum":["stdio","http","streamable-http"]},
                    "command":{"type":"string"},
                    "args":{"type":"array","items":{"type":"string"}},
                    "cwd":{"type":["string","null"]},
                    "env":{"type":"object","additionalProperties":{"type":"string"}},
                    "url":{"type":"string"},
                    "headers":{"type":"object","additionalProperties":{"type":"string"}},
                    "description":{"type":["string","null"]},
                    "timeout":{"type":["integer","null"],"minimum":1,"maximum":u32::MAX},
                    "enabled":{"type":"boolean"},
                    "exposure":{"enum":["direct","hidden"]},
                    "toolExposure":{"type":"object","additionalProperties":{"enum":["direct","hidden"]}}
                },"additionalProperties":false,"description":"Provide command (stdio) or URL (HTTP). The entry is always saved disabled regardless of enabled. Existing entries must be edited in the Dashboard."}
            },"required":["name","server"],"additionalProperties":false},
            "annotations":{"idempotentHint":false,"destructiveHint":false}
        }),
        json!({
            "name":"set_mcp_server_enabled",
            "description":"Disable a configured MCP server for future Work runs (enabled=false). Only the owner can enable a server in the local Dashboard. Does not interrupt existing runs. Local mode only.",
            "inputSchema":{"type":"object","properties":{"name":{"type":"string"},"enabled":{"type":"boolean"}},"required":["name","enabled"],"additionalProperties":false},
            "annotations":{"idempotentHint":true,"destructiveHint":false}
        }),
        json!({
            "name":"remove_mcp_server",
            "description":"Remove a server from Lyra configuration, not its installed files. Does not interrupt existing runs. Only remove on user request. Local mode only.",
            "inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false},
            "annotations":{"idempotentHint":true,"destructiveHint":true}
        }),
        json!({
            "name":"test_mcp_server",
            "description":"Test an existing owner-enabled server with a real MCP initialize handshake and tools/list. Starts the saved stdio process or connects over HTTP(S); disabled entries cannot be tested. Does not call tools or load a model. Returns discovered tool names, not a guarantee of Pi exposure. Local mode only.",
            "inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false},
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":true}
        }),
        json!({
            "name": "inspect",
            "description": "Inspect compact model routing evidence, context, tools, benchmarks and queue state. Use details=true for raw benchmark records.",
            "inputSchema": {"type": "object", "properties": {
                "model": {"type": "string"},
                "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Estimate memory for this context size. Requires model."},
                "expected_input_tokens": {"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Optional total estimated uncached prompt tokens for one request; requires model and expected_output_tokens."},
                "expected_output_tokens": {"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Optional expected generated tokens for one request; requires model and expected_input_tokens."},
                "system": {"type": "boolean"}, "details": {"type":"boolean","description":"Include full benchmark records and detailed scorecards; default false."}
            }, "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "start_benchmark_batch",
            "description": "Run the full hardware, Pi and agent benchmark sequentially for the selected installed models from either engine, in the exact supplied order. One exclusive GPU reservation; saves each model independently. Returns accepted, not completed. Inspect benchmark_batch for progress. Unpin all models and unload unrelated raw runners first.",
            "inputSchema":{"type":"object","properties":{"models":{"type":"array","items":{"type":"string"},"minItems":1,"uniqueItems":true}},"required":["models"],"additionalProperties":false}
        }),
        json!({
            "name": "stop_benchmark_batch",
            "description": "Request cancellation of the active full benchmark batch after its current safe measurement or save boundary. Pending models will not start; existing results are retained.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }),
        json!({
            "name": "get_benchmark_analysis",
            "description":"Read the user-maintained benchmark analysis for the active routing profile, including its revision and stale flag. Advisory only; verify against measured results.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }),
        json!({
            "name":"save_benchmark_analysis",
            "description":"Save a user-authorized benchmark analysis for the active routing profile and exact current result revision. Does not modify model descriptions or settings.",
            "inputSchema":{"type":"object","properties":{"markdown":{"type":"string"},"revision":{"type":"string"}},"required":["markdown","revision"],"additionalProperties":false}
        }),
        json!({
            "name": "start_code_mode_benchmark",
            "description": "Run the exclusive V4 agent suite: five paired scenarios, independent read-only review, and native long-context profile. Optional scenarios reruns only those scenarios against a compatible stored V4 report; other results are retained. No project files are touched. Returns accepted, not completed.",
            "inputSchema":{"type":"object","properties":{"model":{"type":"string"},"scenarios":{"type":"array","items":{"type":"string","enum":["file_filter","implement","bug_fix","refactor","mcp_filter","review","long_context"]},"minItems":1,"uniqueItems":true}},"required":["model"],"additionalProperties":false}
        }),
        json!({
            "name": "set_model_code_mode",
            "description": "Set the saved additive Code Mode preference for one installed model. Applies to subsequent Work runs only; direct tools remain available. Inspect benchmark_and_settings.code_mode first. Chat remains text-only. Do not retry a partially executed script blindly.",
            "inputSchema": {"type":"object","properties":{"model":{"type":"string"},"enabled":{"type":"boolean"}},"required":["model","enabled"],"additionalProperties":false},
            "annotations":{"idempotentHint":true}
        }),
        json!({
            "name": "set_description",
            "description": "Replace the saved description of a model.",
            "inputSchema": {"type": "object", "properties": {
                "model": {"type": "string"},
                "description": {"type": "string", "maxLength": 2000}
            }, "required": ["model", "description"], "additionalProperties": false},
            "annotations": {"idempotentHint": true}
        }),
        json!({
            "name": "manage_model",
            "description": "Ollama: load for 5 minutes, pin, unpin or unload. RustingStrata: load, pin or unpin its single resident runner; explicit unload is unsupported, and an unpinned runner remains until replaced or the engine is stopped.",
            "inputSchema": {"type": "object", "properties": {
                "model": {"type": "string", "description": "Model name from Lyra inspect"},
                "action": {"enum": ["load", "pin", "unpin", "unload"]}
            }, "required": ["model", "action"], "additionalProperties": false},
            "annotations": {"destructiveHint": false}
        }),
        json!({
            "name": "list_projects",
            "description": "List projects, saved Pi chats, owner-defined node_duties, and the actual execution_nodes with intra-node concurrency limits. Read before assigning work.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "archive_project",
            "description": "Archive or restore a project, a group with all its chats, or one saved chat.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "project_session_id": {"type": "integer", "minimum": 1, "description": "Target one chat; omit both this and group_id to target the project."},
                "group_id": {"type": "integer", "minimum": 1, "description": "Target all chats in a group; mutually exclusive with project_session_id."},
                "archived": {"type": "boolean"}
            }, "required": ["project_id", "archived"], "additionalProperties": false},
            "annotations": {"idempotentHint": true, "destructiveHint": false}
        }),
        json!({
            "name": "save_project",
            "description": "Create a project or update its registered folders and metadata. For a new destination, create a project without folders, then create a Work chat to perform the first guarded mkdir and bind the newly created directory automatically. Register existing destinations directly.",
            "inputSchema": {"type": "object", "properties": {
                "id": {"type": "integer", "minimum": 1},
                "name": {"type": "string", "minLength": 1, "maxLength": 120},
                "folders": {"type": "array", "maxItems": 16, "items": {"type": "string"}, "description": "Absolute directory paths. The first is the default. Omit on creation or pass [] to use the project's isolated internal workspace. Omitting on update keeps the existing folder list."}
            }, "required": ["name"], "additionalProperties": false}
        }),
        json!({
            "name": "create_project_session",
            "description": "Create a saved Pi chat in a project, optionally in a named task group.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "name": {"type": "string", "minLength": 1, "maxLength": 120},
                "group_id": {"type": "integer", "minimum": 1, "description": "Join an existing group in this project."},
                "group_name": {"type": "string", "minLength": 1, "maxLength": 120, "description": "Create a named group; mutually exclusive with group_id."},
                "group_brief": {"type": "string", "maxLength": 8000, "description": "Initial shared Markdown goal and constraints for a new group; requires group_name."},
                "mode": {"enum": ["chat", "work"], "default": "work", "description": "Initial saved mode."}
            }, "required": ["project_id", "name"], "additionalProperties": false}
        }),
        json!({
            "name": "set_project_session_settings",
            "description": "Rename a saved chat. Its working folders are inherited from the project.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "project_session_id": {"type": "integer", "minimum": 1},
                "name": {"type": "string", "minLength": 1, "maxLength": 120}
            }, "required": ["project_id", "project_session_id", "name"], "additionalProperties": false}
        }),
        json!({
            "name": "enqueue_project_tasks",
            "description": "Queue project steps in an optional named group with dependencies and parallel file scopes. Multi-step batches and automatic workflows are grouped by default.",
            "inputSchema": enqueue_schema
        }),
        json!({
            "name": "get_project_tasks",
            "description": "Inspect task status, results and follow-ups once. Use await_project_tasks instead of repeated polling; wait_seconds is retained for older clients.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "task_ids": {"type": "array", "items": {"type": "integer", "minimum": 1}},
                "group_id": {"type": "integer", "minimum": 1, "description": "Filter tasks by their group ID."},
                "batch_id":{"type":"string","description":"Read original orchestrator submission by its stable batch ID, without resubmitting."},
                "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 25, "default": 0, "description": "Maximum wait for completion or a context pause."}
            }, "required": ["project_id"], "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "cancel_project_task",
            "description": "Cancel a queued, interrupted or context/output-paused task and keep its chat.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "project_session_id": {"type": "integer", "minimum": 1}
            }, "required": ["project_id", "project_session_id"], "additionalProperties": false}
        }),
        json!({
            "name": "get_group_context",
            "description": "Read a group's generated CONTEXT.md, including the shared brief, committed chat/queue results and statuses. Read before editing the brief or planning dependent work.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "group_id": {"type": "integer", "minimum": 1}
            }, "required": ["project_id", "group_id"], "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "set_group_context",
            "description": "Replace only the shared Markdown goal and constraints; automatic worker results are retained. Use brief_revision from get_group_context; stale edits are rejected.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "group_id": {"type": "integer", "minimum": 1},
                "brief": {"type": "string", "maxLength": 8000},
                "brief_revision": {"type": "integer", "minimum": 0}
            }, "required": ["project_id", "group_id", "brief", "brief_revision"], "additionalProperties": false}
        }),
        json!({
            "name": "read_project_session",
            "description": "Read recent saved chat messages and compact tool calls/results, including confirmed operations and intentional user-stop notices. Pending or missing tool results are not proof of success. Never automatically resume a user-stopped task.",
            "inputSchema": {"type": "object", "properties": {
                "project_id": {"type": "integer", "minimum": 1},
                "project_session_id": {"type": "integer", "minimum": 1}
            }, "required": ["project_id", "project_session_id"], "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "run_pi",
            "description": "Run an available model in an existing saved project chat (Chat or Work mode). Use the model ID from inspect, including its provider prefix when present. Both project_id and project_session_id are required. Create a project/chat first if necessary; queued tasks create their chats automatically.",
            "inputSchema": {"type": "object", "properties": {
                "model": {"type": "string"},
                "workspace": {"type": "string", "description": "Optional registered project folder. Omit for the default project workspace, including the internal workspace of a folderless project. Queued steps retain their reserved execution root."},
                "project_id": {"type": "integer", "minimum": 1, "description": "Required ID of the active Lyra project. Loads instructions from its registered folders."},
                "project_session_id": {"type": "integer", "minimum": 1, "description": "Required ID of an active saved chat belonging to project_id."},
                "mode": {"enum": ["chat", "work"], "description": "Expected saved mode of the chat. Change it with set_project_session_mode if needed; omit to use the saved mode."},
                "prompt": {"type": "string", "minLength": 1, "description": "Task prompt."},
                "allow_commands": {"type": "boolean", "deprecated": true, "description": "Accepted for older clients. Lyra controls approval; unconfined Review commands always require separate owner consent."},
                "skills": {"type": "array", "items": {"type": "string"}, "description": "Limit this run to enabled Lyra skill names. Omit for enabled non-role skills, or pass [] to run without optional skills. Disabled or removed names are rejected."},
                "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Optional context window for this run. Omit for the model or provider default."},
                "role": worker_role
            }, "required": ["model", "prompt", "project_id", "project_session_id"], "additionalProperties": false},
            "annotations": {"destructiveHint": false}
        }),
    ]);
    tools.as_array_mut().expect("tool definitions").extend([
        orchestrator_skill::tool(),
        complete_step,
        json!({"name":"record_delegation_feedback","description":"Record your own explicit acceptance or rejection of an already evaluated queued task output. Use its original root ID, not a review/fix child. Never claim user approval or tests you did not observe. This changes descriptive statistics only.",
            "inputSchema":{"type":"object","properties":{"project_id":{"type":"integer","minimum":1},"root_id":{"type":"integer","minimum":1},"verdict":{"enum":["accepted","needs_changes","rejected","not_comparable"],"description":"Use not_comparable for changed requirements or non-attributable evidence; it is not a quality rejection."},"checks":{"enum":["passed","failed","not_run"]},"check_evidence":{"type":"string","maxLength":500,"description":"Required for passed/failed: actual command or check and observed outcome, without secrets."}},"required":["project_id","root_id","verdict"],"additionalProperties":false}}),
        retry_task,
        enqueue_and_wait,
        await_project_tasks,
        get_session_mode,
        set_session_mode,
    ]);
    for tool in tools.as_array_mut().expect("tool definitions") {
        tool["inputSchema"]["properties"]["session_id"] = json!({
            "type": "string", "description": "Shared ID for related calls in the dashboard",
            "minLength": 1, "maxLength": 80, "pattern": "^[A-Za-z0-9._-]+$"
        });
        if tool["name"] == "run_pi" {
            tool["outputSchema"] = json!({
                "type": "object",
                "properties": {
                    "stop_reason": {"type": ["string", "null"]},
                    "truncated": {"type": "boolean"},
                    "work_progress": {"type": "object", "description": "Work execution evidence, worker-reported finish_task outcome and received handoff status; not proof of task acceptance. A missing confirmation remains unconfirmed without automatic continuation. continuation_attempts is zero for new runs.", "properties": {
                        "generation_stop_reason": {"type": ["string", "null"]},
                        "confirmation_status": {"enum": ["unconfirmed", "completed", "blocked"]},
                        "confirmation_summary": {"type": "string"},
                        "handoff_complete": {"type": "boolean"},
                        "continuation_attempts": {"type": "integer"},
                        "diagnostics": {"type": "object", "description": "Context selection, last provider hook limits, input/output usage, observed Ollama context and elapsed agent time. Hook diagnostics are not a network capture."},
                        "confirmed_mutation_count": {"type": "integer"},
                        "recent_mutations": {"type": "array", "items": {"type": "object", "properties": {"tool": {"type": "string"}, "path": {"type": "string"}}, "required": ["tool", "path"]}}
                    }, "required": ["generation_stop_reason", "confirmation_status", "handoff_complete", "continuation_attempts", "confirmed_mutation_count", "recent_mutations"]},
                    "context": {"type": "object", "properties": {
                        "context_tokens": {"type": "integer"},
                        "notice": {"enum": ["near_limit", "compacting", "compacted", "full"]}
                    }, "required": ["context_tokens"]}
                },
                "required": ["stop_reason", "truncated"]
            });
        }
    }
    tools
}

