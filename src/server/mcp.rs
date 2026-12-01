use std::panic::AssertUnwindSafe;
use std::{fmt::Write, num::NonZeroU32, path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    benchmark, ollama,
    run::{AiAction, ContextNotice, DelegationScope},
};

use super::{
    App,
    context_policy::{AutoChoice, plan_queued_context, release_idle_profiles},
    model_inspection::{Inspect, inspect},
    models::{execute_model_action, model_settings, save_description},
    pi,
    projects::{self, ChatMode},
    providers::{ModelRef, Provider},
    sessions::{Call, Kind},
};

mod orchestrator_skill;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/mcp", post(handle))
}

fn compute_tool(name: &str) -> bool {
    matches!(name, "inspect" | "get_orchestrator_skill" | "list_projects"
        | "create_project_session" | "set_project_session_settings"
        | "get_project_session_mode" | "set_project_session_mode"
        | "read_project_session" | "get_group_context" | "set_group_context"
        | "run_pi" | "enqueue_project_tasks" | "enqueue_and_wait"
        | "await_project_tasks" | "get_project_tasks" | "cancel_project_task"
        | "retry_project_task" | "record_delegation_feedback")
}

fn validate_compute_call(compute: &super::node::Compute, name: &str, args: &Value) -> Result<(), String> {
    if !compute_tool(name) {
        return Err("COMPUTE_ONLY: tool unavailable on the compute server".into());
    }
    if matches!(name, "inspect" | "get_orchestrator_skill" | "list_projects") { return Ok(()); }
    let input = if name == "enqueue_and_wait" { &args["batch"] } else { args };
    if !input["project_id"].as_u64().is_some_and(|id| compute.roots.contains_key(&id)) {
        return Err("COMPUTE_ONLY: select an authorized remote project from list_projects".into());
    }
    if !input["workspace"].is_null() {
        return Err("COMPUTE_ONLY: omit workspace; the remote root is pinned by the server owner".into());
    }
    if matches!(name, "enqueue_project_tasks" | "enqueue_and_wait") {
        if let Some(tasks) = input["tasks"].as_array() {
            if tasks.iter().any(|task| !task["workspace"].is_null()
                || task["external"].as_bool() == Some(true)
                || task["parallel"].as_bool() == Some(true)
                || !task["follow_up"]["launch"].is_null()) {
                return Err("COMPUTE_ONLY: use serial Node tasks; external/launch steps and workspace overrides are disabled".into());
            }
        }
    }
    Ok(())
}

async fn handle(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    if headers.get("mcp-protocol-version").is_some_and(|version| {
        !version
            .to_str()
            .is_ok_and(|version| VERSIONS.contains(&version))
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }

    let id = message.get("id");
    let method = message["method"].as_str();
    if message["jsonrpc"] != "2.0"
        || method.is_none()
        || id.is_some_and(|id| !id.is_string() && !id.is_number())
    {
        return rpc_error(&Value::Null, -32600, "Invalid request");
    }
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = &message["params"];
    let result = match method.unwrap_or_default() {
        "initialize" => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return rpc_error(id, -32602, "protocolVersion required");
            };
            json!({
                "protocolVersion": if VERSIONS.contains(&version) { version } else { VERSIONS[0] },
                "serverInfo": {"name": "lyra", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"tools": {}, "resources": {}},
                "instructions": if let Some(compute) = &app.compute {
                    format!("COMPUTE_ONLY: {} authorized projects on Node {}. Select project_id via list_projects. Configured Pi isolation: {} (runtime startup may still fail). Omit workspace; use relative paths. No desktop shell, local filesystem, MCP, Code Mode, external or parallel steps. No desktop terminal or unrestricted Node shell. Owner-enabled run_sandboxed_check may run native offline read-only checks on the workspace device; run_sandboxed_build, if advertised to a non-review worker, may also write only owner-authorized output directories. The laptop owner may have to approve each native command. Report approval denial, expiration, stop or revoked/unavailable Node access as a blocker; do not resubmit equivalent commands or reconnect automatically without new owner authorization. Report actual checks and restrictions; use independent read-only review. {}", compute.roots.len(), compute.alias, compute.pi_isolation(), orchestrator_skill::INSTRUCTIONS)
                } else { orchestrator_skill::INSTRUCTIONS.to_owned() }
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let mut available = tools();
            if app.compute.is_some() {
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
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return rpc_error(id, -32602, "Tool name required");
            };
            if name == "run_model" {
                return rpc_error(id, -32602, "run_model was removed: create or select a project chat in Chat mode, then call run_pi with project_id and project_session_id.");
            }
            if !matches!(
                name,
                "inspect"
                    | "get_orchestrator_skill"
                    | "set_description"
                    | "set_model_code_mode"
                    | "start_code_mode_benchmark"
                    | "get_benchmark_analysis"
                    | "save_benchmark_analysis"
                    | "start_benchmark_batch"
                    | "stop_benchmark_batch"
                    | "manage_model"
                    | "run_pi"
                    | "list_projects"
                    | "save_project"
                    | "create_project_session"
                    | "set_project_session_settings"
                    | "get_project_session_mode"
                    | "set_project_session_mode"
                    | "read_project_session"
                    | "get_group_context"
                    | "set_group_context"
                    | "archive_project"
                    | "enqueue_project_tasks"
                    | "enqueue_and_wait"
                    | "await_project_tasks"
                    | "get_project_tasks"
                    | "cancel_project_task"
                    | "retry_project_task"
                    | "complete_project_step"
                    | "record_delegation_feedback"
                    | "list_mcp_servers"
                    | "save_mcp_server"
                    | "set_mcp_server_enabled"
                    | "remove_mcp_server"
                    | "test_mcp_server"
            ) {
                return rpc_error(id, -32602, "Unknown tool");
            }
            let mut args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let Some(fields) = args.as_object_mut() else {
                return rpc_error(id, -32602, "Tool arguments must be an object");
            };
            let group = match fields.remove("session_id") {
                None => None,
                Some(Value::String(value)) if is_session_id(&value) => Some(value),
                _ => return rpc_error(id, -32602, "Invalid session_id"),
            };
            if let Some(compute) = &app.compute
                && let Err(error) = validate_compute_call(compute, name, &args)
            {
                return rpc_error(id, -32602, &error);
            }
            let model = args["model"]
                .as_str()
                .filter(|model| ModelRef::parse(model).is_ok());
            let mut detail = model.unwrap_or_default().to_owned();
            if name == "manage_model"
                && let Some(action @ ("load" | "unload" | "pin" | "unpin")) =
                    args["action"].as_str()
            {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(action);
            }
            if name == "inspect"
                && let Some(tokens) = args["context_tokens"].as_u64()
                && (1..=u64::from(u32::MAX)).contains(&tokens)
            {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                let _ = write!(detail, "контекст {tokens} токенов");
            }
            if matches!(name, "save_mcp_server" | "set_mcp_server_enabled" | "remove_mcp_server" | "test_mcp_server")
                && let Some(server) = args["name"].as_str().filter(|name| name.len() <= 120
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
            {
                detail = server.to_owned();
            }
            let mut trace = Call::start(app.clone(), name, model, &detail, group);
            let name = name.to_owned();
            // Keep the operation and its timeline going if its MCP connection closes.
            let result = tokio::spawn(async move {
                let result = call(app, &name, args, &mut trace).await;
                trace.finish(match &result {
                    Ok(output) if output.is_error => Some(&output.text),
                    Err(error) => Some(error),
                    Ok(_) => None,
                });
                result
            })
            .await
            .unwrap_or_else(|_| Err("Lyra tool task failed".into()));
            match result {
                Ok(output) => output.into_result(),
                Err(text) => json!({"isError": true, "content": [{"type": "text", "text": text}]}),
            }
        }
        _ => return rpc_error(id, -32601, "Method not found"),
    };
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_error(id: &Value, code: i32, message: &str) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn tools() -> Value {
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
        "description": "Automatic independent review, fixes, repeat review, and optional startup verification. Attach to the real final implementation/integration step for substantial/risky changes or requested review so routine corrections need no orchestrator round trip. A fully specified mechanical edit with objective verification can be a single task.",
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
        "name": {"type": "string"}, "prompt": {"type": "string", "description": "Bounded actionable specification: goal, verified code context, concrete implementation/review actions, scope, constraints, dependencies, focused checks and handoff. Size peak working context (tools, skills, reads, reasoning, code and results) to the selected model's effective window with headroom; split or reassign if it cannot fit. Do not pass a broad product request as a worker task."}, "model": {"type": "string", "description": "Installed model with sufficient capability AND effective context for this bounded task. Inspect exact tag; High is not a substitute for context capacity. Optional tool or model label for an external step."},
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
        "maximum": projects::queue::MAX_AWAIT_SECONDS, "default": projects::queue::MAX_AWAIT_SECONDS,
        "description": "Server-side wait limit; use the default with a 3600-second Codex MCP timeout. Expiry does not cancel work."});
    let enqueue_and_wait = json!({
        "name": "enqueue_and_wait",
        "description": "Default for the entire settled dependency graph (including sequential tasks and follow_up.review) when no independent orchestrator work is needed. Submit once and wait for completion including automatic review/fix rounds, or actionable failure, pause or ready external step. Do not manually supervise intermediate tasks or routine fixes. Returns task IDs and compact handoffs. Requires stable batch_id; reuse the same batch after a lost response, never duplicate it.",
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
            "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Ollama context for the retry. For context_full, a same-chat retry requires a strictly larger window. For output_limit or a fresh chat, omit to keep the last window."},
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
            "description": "Add or patch one MCP server for subsequent Work runs. Only configure servers explicitly authorized by the user; local processes can execute code. Existing omitted fields are preserved; supplied maps/arrays replace those fields. Use environment references for secrets. Does not start or test the server. Local mode only.",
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
                },"additionalProperties":false,"description":"For new servers, provide command (stdio) or URL (HTTP). Changing transports removes incompatible fields. Omitted fields are unchanged on update."}
            },"required":["name","server"],"additionalProperties":false},
            "annotations":{"idempotentHint":true,"destructiveHint":true}
        }),
        json!({
            "name":"set_mcp_server_enabled",
            "description":"Enable or disable a configured MCP server for future Work runs. Does not interrupt existing runs. Local mode only.",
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
            "description":"Test a configured server (including disabled servers) with a real MCP initialize handshake and tools/list, without calling tools or loading a model. Starts configured stdio processes or connects over HTTP(S); only test user-authorized servers. Returns raw discovered tool names, not a guarantee of Pi exposure. Local mode only.",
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
            "description": "List projects and saved Pi chats with IDs and archive status.",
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
                "allow_commands": {"type": "boolean", "deprecated": true, "description": "Accepted for older clients. Lyra's global command mode controls approval."},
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

pub(super) fn is_session_id(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartCodeModeBenchmark {
    model: String,
    scenarios:Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetModelCodeMode {
    model: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetDescription {
    model: String,
    description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManageModel {
    model: String,
    action: ollama::ModelAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunPi {
    model: String,
    workspace: Option<PathBuf>,
    project_id: Option<u64>,
    project_session_id: Option<u64>,
    request_id: Option<String>,
    mode: Option<ChatMode>,
    context_tokens: Option<NonZeroU32>,
    #[serde(skip)]
    chat_session_id: Option<u64>,
    #[serde(skip)]
    pub(super) context_selection: Option<AutoChoice>,
    prompt: String,
    skills: Option<Vec<String>>,
    #[serde(rename = "allow_commands")]
    _allow_commands: Option<bool>,
    role: Option<pi::Role>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct PiContext {
    pub(super) context_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice: Option<ContextNotice>,
}

#[derive(Serialize)]
struct GenerationInfo {
    stop_reason: Option<String>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<PiContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_progress: Option<pi::WorkProgress>,
}

struct ToolOutput {
    text: String,
    is_error: bool,
    generation: Option<GenerationInfo>,
}

impl ToolOutput {
    fn into_result(self) -> Value {
        let mut result = json!({"content": [{"type": "text", "text": self.text}]});
        if self.is_error {
            result["isError"] = json!(true);
        }
        if let Some(generation) = self.generation {
            result["structuredContent"] = json!(generation);
        }
        result
    }
}

async fn call(
    app: Arc<App>,
    name: &str,
    args: Value,
    trace: &mut Call,
) -> Result<ToolOutput, String> {
    let text = match name {
        "get_orchestrator_skill" => {
            let request: orchestrator_skill::Request = arguments(args)?;
            orchestrator_skill::get(request)
        }
        "list_mcp_servers" => {
            let _: NoArguments = arguments(args)?;
            project_result(super::mcp_servers::list_for_orchestrator(&app).await)
        }
        "save_mcp_server" => project_result(super::mcp_servers::save_for_orchestrator(&app, arguments(args)?).await),
        "set_mcp_server_enabled" => project_result(super::mcp_servers::enable_for_orchestrator(&app, arguments(args)?).await),
        "remove_mcp_server" => project_result(super::mcp_servers::remove_for_orchestrator(&app, arguments(args)?).await),
        "test_mcp_server" => project_result(super::mcp_servers::test_for_orchestrator(&app, arguments(args)?).await),
        "inspect" => {
            let request: Inspect = arguments(args)?;
            inspect(app, request).await
        }
        "start_benchmark_batch" => {
            let request: super::models::BatchProfileRequest = arguments(args)?;
            let models = request.models;
            super::models::start_ordered_benchmark_batch(app, models.clone(), None, false).await
                .map_err(|(_, error)| error)?;
            Ok(json!({"models":models,"status":"accepted","result":"inspect benchmark_batch for progress"}).to_string())
        }
        "stop_benchmark_batch" => {
            if app.task.send_if_modified(crate::run::Snapshot::request_benchmark_batch_stop) {
                Ok(json!({"status":"stop_requested"}).to_string())
            } else { Err("No active cancellable benchmark batch".into()) }
        }
        "get_benchmark_analysis" => {
            let _:NoArguments=arguments(args)?;
            let mode = app.project_models.mode().await;
            tokio::task::spawn_blocking(move||mode.benchmark_analysis(&app)).await.map_err(|e|e.to_string())?.map(|v|v.to_string()).map_err(|e|e.to_string())
        }
        "save_benchmark_analysis" => {
            let request:super::models::AnalysisRequest=arguments(args)?;
            let mode = app.project_models.mode().await;
            let saved=tokio::task::spawn_blocking(move||mode.save_analysis(&app,request.markdown,request.revision)).await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())?;
            if saved {Ok(json!({"saved":true}).to_string())}else{Err("Benchmark results changed; refresh analysis revision".into())}
        }
        "start_code_mode_benchmark" => {
            let request: StartCodeModeBenchmark = arguments(args)?;
            let model = installed_inference_model(&app, &request.model).await?;
            match super::models::start_code_mode_comparison(app, model.clone(), None,request.scenarios).await {
                StatusCode::ACCEPTED => Ok(json!({"model":model,"status":"accepted","result":"inspect with details=true after completion"}).to_string()),
                StatusCode::CONFLICT => Err("Benchmark requires idle Lyra and no pinned or unrelated loaded models".into()),
                _ => Err("Could not start Code Mode benchmark".into()),
            }
        }
        "set_model_code_mode" => {
            let request: SetModelCodeMode = arguments(args)?;
            let model = installed_inference_model(&app, &request.model).await?;
            if app.task.borrow().closed() { return Err("Lyra is stopped".into()); }
            match super::models::save_code_mode(app, model.clone(), request.enabled).await {
                StatusCode::NO_CONTENT => Ok(json!({"model":model,"code_mode":request.enabled,"applies_to":"next Work run"}).to_string()),
                _ => Err("Could not save Code Mode preference".into()),
            }
        }
        "set_description" => {
            let request: SetDescription = arguments(args)?;
            let model = installed_inference_model(&app, &request.model).await?;
            if app.task.borrow().closed() {
                return Err("Lyra is stopped".into());
            }
            match save_description(
                app,
                model.clone(),
                request.description,
                Some(AiAction::Description),
            )
            .await
            {
                StatusCode::NO_CONTENT => Ok(format!("Description saved for {model}")),
                StatusCode::BAD_REQUEST => Err("Description exceeds 2000 characters".into()),
                _ => Err("Could not save description".into()),
            }
        }
        "manage_model" => manage_model(app, arguments(args)?).await,
        "run_pi" => {
            return run_pi(
                app,
                arguments(args)?,
                trace,
                projects::MessageOrigin::Orchestrator,
                None,
            )
            .await;
        }
        "list_projects" => {
            let _: NoArguments = arguments(args)?;
            project_result(projects::work(app, |app| {
                let catalog = app.projects.catalog_summary()?;
                let mut value = serde_json::to_value(catalog)
                    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                if let Some(compute) = &app.compute {
                    if let Some(projects) = value["projects"].as_array_mut() {
                        projects.retain(|project| project["id"].as_u64().is_some_and(|id| compute.roots.contains_key(&id)));
                        for project in projects {
                            let root = &compute.roots[&project["id"].as_u64().expect("authorized project ID")];
                            if root.id != super::remote_workspaces::PRIMARY { project["name"] = json!(root.name); }
                            project["remote_workspace"] = json!({"device": compute.alias, "id":root.id, "name":root.name, "root":root.root, "terminal": false, "pi_isolation": compute.pi_isolation()});
                            if let Some(sessions) = project["sessions"].as_array_mut() {
                                for session in sessions {
                                    if let Some(object) = session.as_object_mut() { object.remove("folder"); }
                                }
                            }
                        }
                    }
                }
                Ok(value)
            }).await)
        }
        "save_project" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| projects::save_project(app, input)).await)
        }
        "create_project_session" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| projects::add_session(app, input)).await)
        }
        "set_project_session_settings" => {
            let input = arguments(args)?;
            project_result(
                projects::work(app, |app| projects::set_session_settings(app, input)).await,
            )
        }
        "get_project_session_mode" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| app.projects.session_mode(input)).await)
        }
        "set_project_session_mode" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| projects::set_session_mode(app, input)).await)
        }
        "get_group_context" => {
            let input = arguments(args)?;
            project_result(projects::work(app, move |app| app.projects.group_context(input)).await)
        }
        "set_group_context" => {
            let input = arguments(args)?;
            project_result(projects::work(app, move |app| projects::set_group_context(app, input)).await)
        }
        "read_project_session" => {
            let input = arguments(args)?;
            project_result(
                projects::work(app, |app| {
                    app.projects.history(input, &app.benchmarks, false)
                })
                .await,
            )
        }
        "archive_project" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| projects::set_archive(app, input)).await)
        }
        "enqueue_project_tasks" => project_result(
            projects::queue::enqueue(app, arguments(args)?, projects::MessageOrigin::Orchestrator)
                .await,
        ),
        "enqueue_and_wait" => project_result(
            projects::queue::enqueue_and_wait(app, arguments(args)?, projects::MessageOrigin::Orchestrator).await,
        ),
        "await_project_tasks" => project_result(projects::queue::await_tasks(app, arguments(args)?).await),
        "retry_project_task" => project_result(projects::queue::retry(app, arguments(args)?).await),
        "get_project_tasks" => project_result(projects::queue::query(app, arguments(args)?).await),
        "record_delegation_feedback" => {
            let input:super::delegation_quality::FeedbackInput=arguments(args)?;
            let store=app.clone();
            tokio::task::spawn_blocking(move||store.delegation_quality.feedback(input,super::delegation_quality::Source::Orchestrator))
                .await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())?;
            app.task.send_modify(crate::run::Snapshot::model_record_changed);
            Ok("Orchestrator feedback saved".into())
        }
        "complete_project_step" => {
            project_result(projects::queue::complete_external(app, arguments(args)?).await)
        }
        "cancel_project_task" => {
            projects::queue::cancel(app, arguments(args)?, false)
                .await
                .map_err(|(_, error)| error)?;
            Ok("Task cancelled".into())
        }
        _ => unreachable!(),
    }?;
    Ok(ToolOutput {
        text,
        is_error: false,
        generation: None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArguments {}

fn project_result(value: Result<impl Serialize, (StatusCode, String)>) -> Result<String, String> {
    serde_json::to_string(&value.map_err(|(_, error)| error)?).map_err(|error| error.to_string())
}

fn arguments<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|error| format!("Invalid arguments: {error}"))
}

async fn installed_inference_model(app: &Arc<App>, requested: &str) -> Result<String, String> {
    let store = app.clone();
    let requested = requested.to_owned();
    tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&requested)?.provider;
        engine.resolve(&store, &requested)
    }).await.map_err(|error| error.to_string())?
}

async fn manage_model(app: Arc<App>, request: ManageModel) -> Result<String, String> {
    if ModelRef::parse(&request.model)?.provider == Provider::RustingStrata && matches!(request.action, ollama::ModelAction::Unload) {
        return Err("RustingStrata unload restarts the entire engine; use the explicit dashboard button".into());
    }
    let model = installed_inference_model(&app, &request.model).await?;
    let admission = app.context_admission.lock().await;
    if !app
        .task
        .send_if_modified(|snapshot| snapshot.begin_model_action(model.clone(), request.action))
    {
        return Err("Lyra is busy or stopped".into());
    }
    drop(admission);
    execute_model_action(
        app,
        model.clone(),
        request.action,
        Some(AiAction::Model(request.action)),
    )
    .await
    .map_err(|_| "Lyra model operation failed")??;
    let action = match request.action {
        ollama::ModelAction::Load => "load",
        ollama::ModelAction::Pin => "pin",
        ollama::ModelAction::Unpin => "unpin",
        ollama::ModelAction::Unload => "unload",
    };
    Ok(format!("model={model} action={action} ok"))
}

pub(super) fn validate_pi_generation(prompt: &str) -> Result<(), String> {
    if prompt.trim().is_empty() {
        return Err("Prompt is empty".into());
    }
    Ok(())
}

fn require_saved_chat(project: Option<u64>, chat: Option<u64>) -> Result<(u64, u64), String> {
    match (project, chat) {
        (Some(project), Some(chat)) if project > 0 && chat > 0 => Ok((project, chat)),
        _ => Err("Model inference requires an existing saved project chat: provide project_id and project_session_id. Use save_project and create_project_session first, or enqueue a project task.".into()),
    }
}

async fn run_pi(
    app: Arc<App>,
    request: RunPi,
    trace: &Call,
    origin: projects::MessageOrigin,
    reserved: Option<u64>,
) -> Result<ToolOutput, String> {
    validate_pi_generation(&request.prompt)?;
    if reserved.is_none() && matches!(origin, projects::MessageOrigin::Orchestrator)
        && !app.project_models.mode().await.allows_model(&request.model)
    {
        return Err(format!("Model is outside active routing profile: {}", request.model));
    }
    let (project_id, owner_id) = require_saved_chat(request.project_id, request.project_session_id)?;
    if let Some(compute) = &app.compute {
        if !compute.roots.contains_key(&project_id) || request.workspace.is_some() {
            return Err("COMPUTE_ONLY: remote project and workspace are pinned".into());
        }
    }
    let session_id = Some(owner_id);
    let requested_workspace = request.workspace;
    let chat_session_id = request.chat_session_id.unwrap_or(owner_id);
    let task_project = projects::work(app.clone(), move |app| {
        app.projects.task(project_id, Some(chat_session_id), requested_workspace.as_deref())
    })
    .await
    .map_err(|(_, error)| error)?;
    if app.compute.is_some() && !task_project.project.folders.is_empty() {
        return Err("COMPUTE_ONLY: refusing a project with local folders".into());
    }
    if reserved.is_none() && task_project.project.has_pending_task(owner_id) {
        return Err("Дождитесь завершения задачи в очереди или отмените её.".into());
    }
    let workspace = task_project.workspace.clone();
    let project = Some(task_project);
    let saved_mode = project.as_ref().and_then(|project| project.mode);
    if let Some((expected, current)) = request.mode.zip(saved_mode)
        && expected != current
    {
        return Err(format!(
            "Режим чата изменился: сейчас {}, ожидался {}.",
            current.as_str(),
            expected.as_str(),
        ));
    }
    let mode = saved_mode.or(request.mode).unwrap_or_default();
    let dashboard = matches!(origin, projects::MessageOrigin::Dashboard);
    let text_only = mode == ChatMode::Chat;
    if text_only && request.role.is_some() {
        return Err("role requires Work mode".into());
    }
    let requested_context = request.context_tokens.map(NonZeroU32::get);
    let store = app.clone();
    let requested = request.model;
    let (model, engine, (mut tokens, think, code_mode)) = tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&requested)?.provider;
        let model = engine.resolve(&store, &requested)?;
        let worker = engine.pi(Some(&store))?;
        let settings = engine.dispatch_settings(&store, &worker, &model, requested_context, text_only, dashboard)?;
        Ok::<_, String>((model, engine, settings))
    }).await.map_err(|error| error.to_string())??;
    let scope = DelegationScope::Project {
        session_id,
        work: !text_only,
    };
    let mut selection = request.context_selection.unwrap_or_else(|| AutoChoice::manual(tokens));
    let delegation = match reserved {
        Some(id) => {
            if tokens.is_none() {
                return Err(format!("Auto context unavailable: {}. Run full benchmark or set context_tokens explicitly.", selection.reason));
            }
            id
        }
        None => {
            let _admission = app.context_admission.lock().await;
            if app.compute.is_some() && app.task.borrow().active_delegation_count() != 0 {
                return Err("Remote workspace is busy; wait for its current task".into());
            }
            if !engine.permits(&app.task.borrow()) || !app.task.borrow().can_begin_delegation(&model, scope) {
                return Err("Lyra is busy, stopped, or the project chat is already active".into());
            }
            if tokens.is_none() {
                let selected = plan_queued_context(&app, &model, requested_context, 1, 1).await?
                    .ok_or("No safe automatic context available while other models are starting or running; wait or specify context_tokens explicitly")?;
                selection = selected;
                tokens = selected.tokens;
                if tokens.is_none() {
                    return Err(format!("Auto context unavailable: {}. Run full benchmark or set context_tokens explicitly.", selected.reason));
                }
            } else if engine == Provider::Ollama && app.task.borrow().active_delegation_count() == 0 {
                release_idle_profiles(&model, tokens, false).await?;
            }
            let id = begin_delegation(&app, &model, scope)?;
            app.task.send_modify(|state| state.set_delegation_context_tokens(id, tokens));
            id
        }
    };
    let context_window = tokens.expect("Pi context selected before delegation");
    if app.resources.limits().collect_runtime {
        // Use the last ordinary telemetry sample only; never poll for profiling.
        let record = model_settings(&app,&model).ok();
        let cache=app.metrics.lock().await;
        let baseline=cache.peek().filter(|(at,_)|at.elapsed()<std::time::Duration::from_secs(8));
        let identity=if engine==Provider::Ollama {
            baseline.and_then(|(_,metrics)|benchmark::current_runtime_identity(metrics,&model))
        }else if selection.source=="measured" {
            record.as_ref().and_then(|r|r.provider_profile.as_ref()).map(|p|p.identity.clone())
        }else{None};
        app.runtime_profiles.begin(delegation,&model,context_window,identity,think.as_ref(),code_mode,
            app.task.borrow().active_delegation_count()>1,baseline.map(|(_,metrics)|metrics),app.resources.limits());
    }
    let context_description = format!("{context_window} tokens; {}: {}", selection.source, selection.reason);
    trace.event(Kind::Pi, "Context window", &context_description, None);
    let skill_store = app.clone();
    let selected = if text_only || app.compute.is_some() { Some(Vec::new()) } else { request.skills };
    let role = request.role;
    let (skills, role_skill_enabled) = match tokio::task::spawn_blocking(move || {
        let skills = skill_store.skills.paths(selected.as_deref())?;
        let role_skill_enabled = match role {
            Some(role) if !text_only && skill_store.compute.is_none() => skill_store.skills.enabled(role.skill_name())?,
            _ => false,
        };
        Ok::<_, String>((skills, role_skill_enabled))
    }).await {
        Ok(Ok(selection)) => selection,
        result => {
            if reserved.is_none() {
                if finish_delegation(&app, delegation, false, false).await {
                    return Ok(user_cancelled_output(trace, context_window));
                }
            }
            return Err(match result {
                Ok(Err(error)) => error,
                _ => "Could not read installed Pi skills".into(),
            });
        }
    };
    let store = app.clone();
    let target = model.clone();
    let prepared = tokio::task::spawn_blocking(move || engine.prepare_worker(&store, &target, context_window))
        .await.map_err(|error| error.to_string()).and_then(|result| result);
    let provider = match prepared {
        Ok(worker) => worker,
        Err(error) => {
            app.runtime_profiles.outcome(delegation, Some(&error), None, None);
            if reserved.is_none() && finish_delegation(&app, delegation, false, false).await {
                return Ok(user_cancelled_output(trace, context_window));
            }
            return Err(error);
        }
    };
    let config = app
        .pi_agent_dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join(format!("lyra-pi-{}", std::process::id())));
    let result = {
        let mut state = app.task.subscribe();
        let task = pi::Task {
            trace,
            skills: &skills,
            agents_file: &app.agents_file,
            project: project.as_ref(),
            origin,
            text_only,
            model: &model,
            provider: &provider,
            delegation,
            context_window: Some(context_window),
            context_description: &context_description,
            think: think.as_ref(),
            code_mode,
            role: request.role,
            role_skill_enabled,
            request_id: (dashboard || reserved.is_some())
                .then_some(request.request_id.as_deref())
                .flatten(),
        };
        tokio::select! {
            biased;
            cancelled = async {
                // Drop the watch borrow before cancellation can drop a pending command.
                state.wait_for(|snapshot| snapshot.closed() || snapshot.delegation_stopping(delegation))
                    .await.is_ok_and(|snapshot| !snapshot.closed())
            } => {
                if cancelled { None } else { Some(Err("Lyra stopped".into())) }
            },
            result = AssertUnwindSafe(pi::run(&workspace, &model, &request.prompt, &config, tokens, Some(task)))
                .catch_unwind() => Some(match result {
                    Ok(reply) => reply,
                    Err(_) => Err("Pi failed with an internal Lyra error".into()),
                }),
        }
    };
    let Some(result) = result else {
        finish_delegation(&app, delegation, false, false).await;
        return Ok(user_cancelled_output(trace, context_window));
    };
    let error = match &result {
        Ok(reply) => reply.error.as_deref(),
        Err(error) => Some(error.as_str()),
    };
    app.runtime_profiles.outcome(delegation,error,result.as_ref().ok().map(|reply|&reply.agent_usage),
        result.as_ref().ok().and_then(|reply|reply.observed_context_tokens));
    if let Some(error) = error {
        trace.event(Kind::Pi, "Pi", error, Some("error"));
    }
    let context_full = error.is_some_and(pi::is_context_overflow)
        || result.as_ref().is_ok_and(|reply| reply.context_overflow);
    if context_full {
        app.task.send_if_modified(|snapshot| {
            snapshot.delegation_context(delegation, ContextNotice::Full)
        });
    }
    let context = Some(PiContext {
        context_tokens: context_window,
        notice: app.task.borrow().context_notice(delegation),
    });
    if finish_delegation(&app, delegation, !context_full && error.is_none(), false).await {
        return Ok(user_cancelled_output(trace, context_window));
    }
    if context_full {
        let work_progress = result.as_ref().ok().and_then(|reply| reply.work_progress.clone());
        let evidence = work_progress.as_ref().map(pi::WorkProgress::recovery_note).unwrap_or_default();
        return Ok(ToolOutput {
            text: format!(
                "Контекст модели заполнен. Окно Pi: {context_window} токенов. Увеличьте окно или начните новый чат с кратким состоянием задачи.{evidence}"
            ),
            is_error: true,
            generation: Some(GenerationInfo {
                stop_reason: Some("context_full".into()),
                truncated: true,
                                text_only: text_only.then_some(true),
                context,
                work_progress,
            }),
        });
    }
    let reply = result?;
    let is_error = reply.error.is_some();
    if reserved.is_none() && !is_error && !reply.text.trim().is_empty()
        && !matches!(reply.stop_reason.as_deref(), Some("aborted" | "error"))
        && let Some(project) = &project
        && let Some(session_id) = project.session_id
    {
        let project_id = project.project.id;
        let text = reply.text.clone();
        let truncated = reply.truncated;
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64;
        match projects::work(app.clone(), move |app| app.projects.record_group_answer(
            project_id, session_id, &text, truncated, timestamp
        )).await {
            Ok(true) => app.task.send_modify(crate::run::Snapshot::projects_changed),
            Ok(false) => {},
            Err((_, error)) => trace.event(Kind::Pi, "Group context", &error, Some("error")),
        }
    }
    let status = if reply.stop_reason.as_deref() == Some("length") {
        " (output limit reached)"
    } else if reply.truncated {
        " (partial answer)"
    } else {
        ""
    };
    let evidence = reply.work_progress.as_ref().map(pi::WorkProgress::recovery_note).unwrap_or_default();
    Ok(ToolOutput {
        text: reply
            .error
            .map(|error| format!("{error}{evidence}"))
            .unwrap_or_else(|| format!("{model}{status}\n{}", reply.text)),
        is_error,
        generation: Some(GenerationInfo {
            stop_reason: reply.stop_reason,
            truncated: reply.truncated,
                        text_only: text_only.then_some(true),
            context,
            work_progress: reply.work_progress,
        }),
    })
}

pub(super) fn queued_request(
    key: &projects::SessionKey,
    model: String,
    input: projects::queue::Prompt,
    role: Option<pi::Role>,
    chat_session_id: Option<u64>,
) -> RunPi {
    RunPi {
        model,
        prompt: input.prompt,
        skills: input.skills,
        context_tokens: input.context_tokens,
        chat_session_id,
        context_selection: None,
        workspace: None,
        project_id: Some(key.project_id),
        project_session_id: Some(key.project_session_id),
        request_id: Some(format!("queue-{}", key.project_session_id)),
        mode: Some(ChatMode::Work),
        _allow_commands: None,
        role,
    }
}

pub(super) async fn run_queued(
    app: Arc<App>,
    request: RunPi,
    origin: projects::MessageOrigin,
    delegation: u64,
) -> (projects::queue::Status, projects::queue::JobResult) {
    use projects::queue::{JobResult, Status};

    let trace = Call::untracked(app.clone());
    let result = run_pi(app.clone(), request, &trace, origin, Some(delegation)).await;
    let mut pending = {
        let snapshot = app.task.borrow();
        snapshot
            .has_delegation(delegation)
            .then(|| snapshot.delegation_stopping(delegation))
    };
    if pending.is_some() {
        pending = Some(finish_delegation(&app, delegation, false, false).await);
    }
    match result {
        Ok(reply) => {
            let (stop_reason, truncated, context, work_progress) =
                reply.generation.map_or((None, false, None, None), |details| {
                    (details.stop_reason, details.truncated, details.context, details.work_progress)
                });
            let status = match stop_reason.as_deref() {
                Some(projects::USER_STOP_REASON) => Status::Cancelled,
                Some("context_full") => Status::ContextFull,
                Some("length") => Status::OutputLimit,
                Some("file_conflict" | "task_blocked" | "task_incomplete") => Status::Blocked,
                _ if app.task.borrow().closed() && (reply.is_error || truncated || stop_reason.as_deref() != Some("stop")) => Status::Interrupted,
                _ if reply.is_error => Status::Failed,
                _ if truncated || stop_reason.as_deref() != Some("stop") => Status::Blocked,
                _ => Status::Completed,
            };
            (
                status,
                JobResult {
                    text: reply.text,
                    stop_reason,
                    truncated,
                    context,
                    work_progress,
                },
            )
        }
        Err(text) => (
            if pending == Some(true) {
                Status::Cancelled
            } else if app.task.borrow().closed() {
                Status::Interrupted
            } else {
                Status::Failed
            },
            JobResult {
                text: if pending == Some(true) { projects::USER_STOP_TEXT.into() } else { text },
                stop_reason: if pending == Some(true) { Some(projects::USER_STOP_REASON.into()) } else if app.task.borrow().closed() { Some("interrupted".into()) } else { None },
                truncated: pending != Some(true) && app.task.borrow().closed(),
                context: None,
                work_progress: None,
            },
        ),
    }
}

pub(super) async fn run_project_chat(
    State(app): State<Arc<App>>,
    Json(request): Json<RunPi>,
) -> Result<Json<Value>, (StatusCode, String)> {
    if request.project_id.is_none() || request.project_session_id.is_none() {
        return Err((StatusCode::BAD_REQUEST, "Choose a project session".into()));
    }
    if request
        .request_id
        .as_deref()
        .is_some_and(|id| !is_session_id(id))
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid request_id".into()));
    }
    tokio::spawn(async move {
        let trace = Call::untracked(app.clone());
        match run_pi(
            app,
            request,
            &trace,
            projects::MessageOrigin::Dashboard,
            None,
        )
        .await
        {
            Ok(reply) if !reply.is_error => Ok(Json(reply.into_result())),
            Ok(reply) => Err((StatusCode::BAD_REQUEST, reply.text)),
            Err(error) => Err((StatusCode::BAD_REQUEST, error)),
        }
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

#[derive(Deserialize)]
pub(super) struct StopProjectChat {
    delegation_id: u64,
    project_session_id: u64,
}

pub(super) async fn stop_project_chat(
    State(app): State<Arc<App>>,
    Json(request): Json<StopProjectChat>,
) -> StatusCode {
    if app.task.send_if_modified(|snapshot| {
        snapshot.stop_project_delegation(request.delegation_id, request.project_session_id)
    }) {
        let session_id = request.project_session_id;
        if let Err((_, error)) = projects::work(app.clone(), move |app| {
            app.projects.record_user_stop(session_id)
        }).await {
            eprintln!("Could not persist user stop: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        app.task.send_modify(crate::run::Snapshot::projects_changed);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

fn begin_delegation(app: &App, model: &str, scope: DelegationScope) -> Result<u64, String> {
    let mut id = None;
    app.task.send_if_modified(|snapshot| {
        id = snapshot.begin_delegation(model, scope);
        id.is_some()
    });
    id.ok_or_else(|| "Lyra is busy, stopped, or the project chat is already active".into())
}

fn user_cancelled_output(trace: &Call, context_window: u32) -> ToolOutput {
    let text = projects::USER_STOP_TEXT;
    trace.event(Kind::Pi, "Остановлено пользователем", text, Some("ok"));
    ToolOutput {
        text: text.into(),
        is_error: false,
        generation: Some(GenerationInfo {
            stop_reason: Some(projects::USER_STOP_REASON.into()),
            truncated: false,
                        text_only: None,
            context: Some(PiContext { context_tokens: context_window, notice: None }),
            work_progress: None,
        }),
    }
}

async fn finish_delegation(app: &App, id: u64, succeeded: bool, context_changed: bool) -> bool {
    {
        let mut cache=app.metrics.lock().await;
        if let Some((at,metrics))=cache.peek() {
            app.runtime_profiles.observe(at,metrics,app.task.borrow().active_delegation_count()>1);
        }
        cache.invalidate();
    }
    let mut stopped = false;
    app.task.send_modify(|snapshot| {
        stopped = snapshot.delegation_stopping(id);
        snapshot.finish_delegation(id, succeeded && !stopped);
        if context_changed {
            snapshot.model_record_changed();
        }
    });
    if app.runtime_profiles.finish(id,succeeded&&!stopped,stopped) {
        app.task.send_modify(crate::run::Snapshot::model_record_changed);
    }
    stopped
}

#[cfg(test)]
mod saved_chat_policy_tests {
    use super::*;
    use crate::server::model_inspection::routing_cost;

    #[test]
    fn routing_reference_requires_verified_fixed_context_and_known_usage() {
        let record:benchmark::Record=serde_json::from_value(json!({"fixed_comparison":{
            "protocol":"benchmark_v5_fixed_4k","status":"complete","context_tokens":4096,
            "summary":{"load_ready_ms":{"median":1000,"samples":3},
            "warm_native_prefill_tokens_per_second":{"median":100,"samples":3},
            "warm_observed_decode_tokens_per_second":{"median":50,"samples":3}}
        }})).unwrap();
        let warm=routing_cost(&record,Some(true),Some(vec![4096]),Some(4096),Some((100,50)));
        assert_eq!(warm["reference_estimate"]["selected_reference_ms"],2000.0);
        let cold=routing_cost(&record,Some(true),Some(vec![8192]),Some(4096),Some((100,50)));
        assert_eq!(cold["reference_estimate"]["selected_reference_ms"],3000.0);
        let unknown=routing_cost(&record,Some(true),None,Some(4096),Some((100,50)));
        assert!(unknown["reference_estimate"]["selected_reference_ms"].is_null());
        for (identity,context,workload) in [(None,4096,Some((100,50))),(Some(false),4096,Some((100,50))),
            (Some(true),8192,Some((100,50))),(Some(true),4096,None),(Some(true),4096,Some((4096,1)))] {
            assert!(routing_cost(&record,identity,Some(vec![4096]),Some(context),workload)["reference_estimate"].is_null());
        }
    }

    #[test]
    fn direct_inference_requires_both_saved_ids() {
        for (project, chat) in [(None, None), (Some(1), None), (None, Some(2)), (Some(0), Some(2)), (Some(1), Some(0))] {
            assert!(require_saved_chat(project, chat).is_err());
        }
        assert_eq!(require_saved_chat(Some(1), Some(2)).unwrap(), (1, 2));
    }

    #[test]
    fn mcp_advertises_only_saved_chat_inference() {
        let definitions = tools();
        let definitions = definitions.as_array().unwrap();
        assert!(!definitions.iter().any(|tool| tool["name"] == "run_model"));
        let run = definitions.iter().find(|tool| tool["name"] == "run_pi").unwrap();
        let required = run["inputSchema"]["required"].as_array().unwrap();
        for field in ["model", "prompt", "project_id", "project_session_id"] {
            assert!(required.iter().any(|value| value == field));
        }
    }
}
