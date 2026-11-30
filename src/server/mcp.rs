use std::panic::AssertUnwindSafe;
use std::{collections::BTreeSet, fmt::Write, num::NonZeroU32, path::PathBuf, sync::Arc};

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
    benchmark, context, model_name, ollama,
    run::{AiAction, ContextNotice, DelegationScope},
    telemetry,
};

use super::{
    App,
    ai_settings::AI_SETTINGS,
    models::{execute_model_action, model_settings, save_description},
    pi,
    projects::{self, ChatMode},
    providers::{self, ModelRef, Provider},
    sessions::{Call, Kind},
};

mod orchestrator_skill;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/mcp", post(handle))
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
                "instructions": orchestrator_skill::INSTRUCTIONS
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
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
        "description": "Automatic independent review, fixes, repeat review, and optional startup verification. Attach to the real final implementation/integration step by default so routine corrections need no orchestrator round trip.",
        "properties": {
            "review": stage,
            "launch": stage,
            "max_fixes": {"type": "integer", "minimum": 0, "maximum": 8, "description": "Optional total fix limit across review rounds."}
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
            "description": "Read system load, local models, benchmarks, memory estimates, and Lyra queue settings.",
            "inputSchema": {"type": "object", "properties": {
                "model": {"type": "string"},
                "context_tokens": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Estimate memory for this context size. Requires model."},
                "expected_input_tokens": {"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Optional total estimated uncached prompt tokens for one request; requires model and expected_output_tokens."},
                "expected_output_tokens": {"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Optional expected generated tokens for one request; requires model and expected_input_tokens."},
                "system": {"type": "boolean"}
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
struct Inspect {
    model: Option<String>,
    context_tokens: Option<NonZeroU32>,
    expected_input_tokens: Option<NonZeroU32>,
    expected_output_tokens: Option<NonZeroU32>,
    #[serde(default)]
    system: bool,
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
            let model = installed_model(&request.model).await?;
            match super::models::start_code_mode_comparison(app, model.clone(), None,request.scenarios).await {
                StatusCode::ACCEPTED => Ok(json!({"model":model,"status":"accepted","result":"inspect benchmark_and_settings.code_mode_benchmark after completion"}).to_string()),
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
            project_result(projects::work(app, |app| app.projects.catalog_summary()).await)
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

pub(super) fn resolve_model(installed: &[String], name: &str) -> Result<String, String> {
    let requested = ModelRef::parse(name)?;
    installed
        .iter()
        .find(|model| model.as_str() == name)
        .or_else(|| {
            installed
                .iter()
                .find(|model| requested.provider == Provider::Ollama && !model.contains("::") && ollama::same_model(model, name))
        })
        .cloned()
        .ok_or_else(|| format!("Model is not installed: {name}"))
}

async fn installed_inference_model(app: &Arc<App>, requested: &str) -> Result<String, String> {
    let store = app.clone();
    let requested = requested.to_owned();
    tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&requested)?.provider;
        resolve_model(&engine.catalog(&store)?, &requested)
    }).await.map_err(|error| error.to_string())?
}

async fn installed_model(requested: &str) -> Result<String, String> {
    let name = model_name(requested)?;
    let installed = tokio::task::spawn_blocking(ollama::installed_models)
        .await
        .ok()
        .flatten()
        .ok_or("Ollama unavailable")?;
    resolve_model(&installed, &name)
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
    let session_id = Some(owner_id);
    let requested_workspace = request.workspace;
    let chat_session_id = request.chat_session_id.unwrap_or(owner_id);
    let task_project = projects::work(app.clone(), move |app| {
        app.projects.task(project_id, Some(chat_session_id), requested_workspace.as_deref())
    })
    .await
    .map_err(|(_, error)| error)?;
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
    let store = app.clone();
    let requested = request.model;
    let (model, engine, mut provider, thinking_capability) = tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&requested)?.provider;
        let model = resolve_model(&engine.catalog(&store)?, &requested)?;
        let provider = engine.pi(Some(&store))?;
        let capability = if engine == Provider::RustingStrata {
            store.strata_models.thinking_capability(&provider, &model)
        } else {
            super::rustingstrata::ThinkingCapability::Unknown
        };
        Ok::<_, String>((model, engine, provider, capability))
    }).await.map_err(|error| error.to_string())??;
    let dashboard = matches!(origin, projects::MessageOrigin::Dashboard);
    let store = app.clone();
    let source = model.clone();
    let text_only = mode == ChatMode::Chat;
    if text_only && request.role.is_some() {
        return Err("role requires Work mode".into());
    }
    let requested_context = request.context_tokens.map(NonZeroU32::get);
    let managed_context = engine.managed_context(&app, &model, requested_context)?;
    let (mut tokens, think, code_mode) = if engine == Provider::RustingStrata {
        let record = model_settings(&app, &model)?;
        if !text_only && record.tools_unsupported() {
            return Err(format!("{model}: RustingStrata rejected native tools. Select another model or rerun the Pi check after updating the engine. Chat remains available."));
        }
        if !text_only && record.pi_check == Some(false) {
            return Err(format!("{model} failed Lyra's Pi check. Repeat the check or select another model."));
        }
        (managed_context, thinking_capability.effective(record.think), record.code_mode)
    } else { tokio::task::spawn_blocking(move || {
        let estimate = context::estimate(&source);
        if text_only && estimate.as_ref().and_then(|info| info.capabilities.as_ref())
            .is_some_and(|capabilities| !capabilities.iter().any(|item| item == "completion"))
        {
            return Err(format!("Модель {source} не поддерживает текстовые ответы."));
        }
        let unsupported = estimate.as_ref().and_then(|info| info.supports_agent_tools()) == Some(false);
        if unsupported && !text_only {
            return Err(if dashboard {
                format!("Модель {source} не поддерживает инструменты Pi для режима Work. Выберите другую модель или переключитесь на Chat.")
            } else {
                format!("{source} lacks Ollama text generation or tool calling support required for agentic Pi tasks. Inspect another model.")
            });
        }
        let record = model_settings(&store, &source)?;
        let failed = record.pi_check == Some(false);
        if failed && !text_only {
            return Err(if dashboard {
                format!("Модель {source} не прошла проверку Pi для режима Work. Выберите другую модель, повторите проверку или переключитесь на Chat.")
            } else {
                format!("{source} failed Lyra's Pi benchmark. Choose another model or rerun the Pi benchmark in Lyra.")
            });
        }
        if let Some(tokens) = requested_context {
            context::validate_window(&source, tokens, estimate.as_ref())?;
        }
        let tokens = requested_context.or(record.context_tokens);
        Ok((tokens, record.think, record.code_mode))
    })
    .await
    .map_err(|error| error.to_string())?? };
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
    let selected = if text_only { Some(Vec::new()) } else { request.skills };
    let role = request.role;
    let (skills, role_skill_enabled) = match tokio::task::spawn_blocking(move || {
        let skills = skill_store.skills.paths(selected.as_deref())?;
        let role_skill_enabled = match role {
            Some(role) if !text_only => skill_store.skills.enabled(role.skill_name())?,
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
    if engine == Provider::RustingStrata {
        let store = app.clone();
        let target = model.clone();
        // The endpoint may have changed between catalog lookup and reservation.
        let prepared = tokio::task::spawn_blocking(move || {
            let worker = engine.pi(Some(&store))?;
            store.strata_models.prepare(&worker, &target, context_window)?;
            Ok::<_, String>(worker)
        }).await.map_err(|error| error.to_string()).and_then(|result| result);
        match prepared {
            Ok(worker) => provider = worker,
            Err(error) => {
                app.runtime_profiles.outcome(delegation,Some(&error),None,None);
                if reserved.is_none() && finish_delegation(&app, delegation, false, false).await {
                    return Ok(user_cancelled_output(trace, context_window));
                }
                return Err(error);
            }
        }
    }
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

async fn inspect(app: Arc<App>, request: Inspect) -> Result<String, String> {
    let workload=request.expected_input_tokens.zip(request.expected_output_tokens)
        .map(|(input,output)|(input.get(),output.get()));
    if request.expected_input_tokens.is_some()!=request.expected_output_tokens.is_some()
        || (workload.is_some()&&request.model.is_none()) {
        return Err("Both expected token counts and model are required for a routing estimate".into());
    }
    if request.context_tokens.is_some() && request.model.is_none() {
        return Err("context_tokens requires model".into());
    }
    if let Some(requested) = request.model.as_ref()
        && let model = ModelRef::parse(requested)?
        && model.provider != Provider::Ollama
    {
        let engine = model.provider;
        let model = requested.clone();
        let store = app.clone();
        let (model, benchmark) = tokio::task::spawn_blocking(move || {
            let model = resolve_model(&engine.catalog(&store)?, &model)?;
            let benchmark = store.strata_benchmarks.get(&model).map_err(|error| error.to_string())?;
            Ok::<_, String>((model, benchmark))
        }).await.map_err(|error| error.to_string())??;
        let selection = match engine.managed_context(&app, &model, request.context_tokens.map(NonZeroU32::get))? {
            Some(tokens) => AutoChoice::manual(Some(tokens)),
            None => { let metrics = fresh_metrics(&app).await; app.strata_models.auto_context(&app, &model, &metrics.gpus) }
        };
        let context_window = selection.tokens;
        let context_source = selection.source;
        let metrics=app.metrics.lock().await.sample().await;
        let store=app.clone();
        let name=model.clone();
        let (current,residency)=tokio::task::spawn_blocking(move||{
            let provider=Provider::RustingStrata.pi(Some(&store)).ok();
            let current=provider.as_ref().and_then(|p|store.strata_models.profile_identity(p,&name,&metrics.gpus).ok()).map(|(id,_)|id);
            let residency=provider.as_ref().and_then(|p|store.strata_models.residency(p).ok())
                .and_then(|v|serde_json::to_value(v).ok());
            (current,residency)
        }).await.map_err(|e|e.to_string())?;
        let residents=rs_resident_windows(&model,residency.as_ref());
        let identity=benchmark.fixed_comparison.as_ref().and_then(|r|fixed_rs_identity(r,current.as_deref()));
        let scorecard=benchmark.code_mode_benchmark.as_ref().map(|report|{
            let recorded=report.environment.as_ref().and_then(|v|v["rustingstrata_identity"].as_str());
            report.scorecard_with_identity(recorded.zip(current.as_deref()).map(|(a,b)|a==b))
        });
        let cost=routing_cost(&benchmark,identity,residents,context_window.map(u64::from),workload);
        return Ok(json!({ "model": model, "context_tokens": context_window, "context_source": context_source, "context_reason": selection.reason,
            "benchmark_and_settings": benchmark, "agent_benchmark_scorecard":scorecard,"routing_cost":cost,
            "delegation_quality":app.delegation_quality.export(Some(&model),None,false),"busy": app.task.borrow().busy() }).to_string());
    }
    let metrics = app.metrics.lock().await.sample().await;
    let mut output = format!("busy={}", app.task.borrow().busy());
    if let Some(batch) = app.task.borrow().benchmark_batch() {
        write!(output, "\nbenchmark_batch={}", json!(batch)).expect("writing to String");
    }
    if request.model.is_none() {
        let store = app.clone();
        let (mode, roles) = app.project_models.snapshot().await;
        let mut inference_models = metrics.installed_models().unwrap_or_default().to_vec();
        inference_models.extend(tokio::task::spawn_blocking(move || providers::additional_models(&store)).await.unwrap_or_default());
        inference_models.retain(|name| mode.allows_model(name));
        write!(output, "\ninference_models={}", json!(inference_models)).expect("writing to String");
        let mut quality=app.delegation_quality.export(None,None,false);
        if let Some(models)=quality["models"].as_object_mut(){models.retain(|name,_|inference_models.contains(name));}
        if let Some(rows)=quality["by_category"].as_array_mut(){rows.retain(|row|row["model"].as_str().is_some_and(|name|inference_models.iter().any(|model|model==name)));}
        write!(output,"\ndelegation_quality={quality}").expect("writing to String");
        let store = app.clone();
        let skills = tokio::task::spawn_blocking(move || store.skills.list()).await
            .map_err(|_| "Could not read skills")?
            .map_err(|error| error.to_string())?;
        write!(
            output,
            "\n{}",
            json!({
                "skills": skills,
                "model_intelligence": roles,
                "routing_profile": mode,
                "model_selection_policy": "Low is only for trivial, fully specified mechanical fixes (typos, literal replacements, formatting); never delegate implementation or fixes requiring reasoning to Low. Medium is the minimum for writing code, debugging and refactoring. High is preferred for complex implementation, architectural or subtle behavioral fixes and review. Escalate after a failed attempt; never downgrade merely to save memory. Unclassified models require evidence of sufficient capability.",
                "parallel_project_tasks": AI_SETTINGS.parallel_project_tasks,
                "parallel_project_models": AI_SETTINGS.parallel_project_models,
            })
        )
        .expect("writing to String");
    }
    if let Some(requested) = request.model {
        let model = resolve_model(
            metrics.installed_models().ok_or("Ollama unavailable")?,
            &model_name(&requested)?,
        )?;
        let store = app.clone();
        let source = model.clone();
        let (record, estimate) = tokio::task::spawn_blocking(move || {
            let record = store.benchmarks.get(&source)?;
            Ok::<_, std::io::Error>((record, context::estimate_auto(&source).unwrap_or_default()))
        })
        .await
        .map_err(|_| "Could not read model details")?
        .map_err(|_| "Could not read benchmark data")?;
        let loaded = metrics.models.as_ref().map(|models| {
            models
                .iter()
                .filter(|entry| entry.name == model)
                .collect::<Vec<_>>()
        });
        let requested_tokens = request.context_tokens.map(|tokens| u64::from(tokens.get()));
        let resident = loaded.as_ref().and_then(|entries| {
            entries
                .iter()
                .find(|entry| {
                    entry.context_length
                        == requested_tokens.or(record.context_tokens.map(u64::from))
                })
                .or_else(|| {
                    if requested_tokens.is_some() {
                        entries.iter().find(|entry| !entry.is_pinned())
                    } else {
                        entries.first()
                    }
                })
                .copied()
        });
        let idle = !app.task.borrow().busy();
        let reclaimable = if idle { preview_reclaimable(&app, &metrics, &model, &record) } else { 0 };
        let solo = auto_context_estimate(&app, &metrics, &model, &record, &estimate, 1, 1, reclaimable);
        let parallel = auto_context_estimate(&app, &metrics, &model, &record, &estimate, AI_SETTINGS.parallel_project_tasks, AI_SETTINGS.parallel_project_models, reclaimable);
        let memory = memory_estimate(
            &app, &metrics,
            &model,
            &record,
            &estimate,
            resident,
            requested_tokens.or(record.context_tokens.map(u64::from)).or(solo.tokens.map(u64::from)),
            reclaimable,
        );
        let thinking_supported = if !estimate.thinking_options.is_empty() {
            Some(true)
        } else if estimate.thinking["values"].is_array() || estimate.capabilities.is_some() {
            Some(false)
        } else {
            None
        };
        let cost=ollama_routing_cost(&record,&metrics,&model,requested_tokens.or(record.context_tokens.map(u64::from)).or(solo.tokens.map(u64::from)),workload);
        write!(
            output,
            "\n{}",
            json!({
                "model": model,
                "routing_cost":cost,
                "delegation_quality":app.delegation_quality.export(Some(&model),None,false),
                "agent_benchmark_scorecard":record.code_mode_benchmark.as_ref().map(|report|report.scorecard_with_identity(
                    report.identity_matches(metrics.model_digests.as_ref().and_then(|d|d.get(&model)),metrics.ollama_version.as_ref()))),
                "code_mode_benchmark_identity_matches": record.code_mode_benchmark.as_ref().and_then(|report| report.identity_matches(metrics.model_digests.as_ref().and_then(|d| d.get(&model)), metrics.ollama_version.as_ref())),
                "benchmark_and_settings": record,
                "loaded": loaded,
                "memory_estimate": memory,
                "max_context_tokens": estimate.max_context_tokens,
                "auto_context": {
                    "solo_tokens": solo.tokens,
                    "solo_source": solo.source,
                    "solo_reason": solo.reason,
                    "parallel_tokens": parallel.tokens,
                    "parallel_source": parallel.source,
                    "parallel_reason": parallel.reason,
                    "estimated_kv_bytes_per_token": estimate.auto_kv_bytes_per_token,
                    "estimated_fixed_cache_bytes": estimate.auto_fixed_cache_bytes,
                    "policy": "Omit context_tokens to use saved manual setting or VRAM-aware Auto at dispatch. Solo uses available VRAM; parallel shares the budget. Estimates are not guaranteed."
                },
                "ollama_agent_tools": match estimate.supports_agent_tools() {
                    Some(true) => "advertised",
                    Some(false) => "unsupported",
                    None => "unknown",
                },
                "thinking": {
                    "supported": thinking_supported,
                    "controls": estimate.thinking
                }
            })
        )
        .expect("writing to String");
    } else if !request.system {
        append_summary(&mut output, &app, &metrics).await?;
    }

    if request.system {
        let ram = app.ram.lock().await.sample().await;
        write!(
            output,
            "\n{}",
            json!({
                "cpu_percent": metrics.cpu_percent, "ram": metrics.ram, "gpus": metrics.gpus,
                "ram_breakdown": ram
            })
        )
        .expect("writing to String");
    }
    Ok(output)
}

async fn append_summary(
    output: &mut String,
    app: &Arc<App>,
    metrics: &telemetry::Metrics,
) -> Result<(), String> {
    write!(
        output,
        "\nCPU {}%; RAM free/total GiB {}",
        number(metrics.cpu_percent),
        memory_pair(metrics.ram.as_ref())
    )
    .expect("writing to String");
    for gpu in &metrics.gpus {
        write!(
            output,
            "\nGPU {} {}%; VRAM free/total GiB {}",
            gpu.name,
            number(gpu.load.map(f64::from)),
            memory_pair(gpu.vram.as_ref())
        )
        .expect("writing to String");
    }
    let mode = app.project_models.mode().await;
    let store = app.clone();
    let mut names = metrics.installed_models().unwrap_or_default().to_vec();
    names.extend(tokio::task::spawn_blocking(move || providers::additional_models(&store)).await.unwrap_or_default());
    names.retain(|name| mode.allows_model(name));
    let store = app.clone();
    let snapshot=metrics.clone();
    let (fixed, rs_scorecards,costs) = tokio::task::spawn_blocking(move || {
        let mut results = serde_json::Map::new();
        let mut rs_scorecards=serde_json::Map::new();
        let mut costs=serde_json::Map::new();
        let rs_provider=if names.iter().any(|name|name.starts_with("rustingstrata::")) {Provider::RustingStrata.pi(Some(&store)).ok()}else{None};
        let rs_residency=rs_provider.as_ref().and_then(|p|store.strata_models.residency(p).ok()).and_then(|v|serde_json::to_value(v).ok());
        for name in names {
            if let Ok(record) = model_settings(&store, &name) {
                if name.starts_with("rustingstrata::") {
                    let current=if record.fixed_comparison.is_some()||record.code_mode_benchmark.is_some(){
                        rs_provider.as_ref().and_then(|provider|store.strata_models.profile_identity(provider,&name,&snapshot.gpus).ok()).map(|(id,_)|id)
                    }else{None};
                    let identity=record.fixed_comparison.as_ref().and_then(|r|fixed_rs_identity(r,current.as_deref()));
                    costs.insert(name.clone(),routing_cost(&record,identity,rs_resident_windows(&name,rs_residency.as_ref()),record.context_tokens.map(u64::from),None));
                    if let Some(report)=record.code_mode_benchmark.as_ref(){
                        let recorded=report.environment.as_ref().and_then(|v|v["rustingstrata_identity"].as_str());
                        let matches=recorded.zip(current.as_deref()).map(|(a,b)|a==b);
                        rs_scorecards.insert(name.clone(),report.scorecard_with_identity(matches));
                    }
                } else {
                    costs.insert(name.clone(),ollama_routing_cost(&record,&snapshot,&name,record.context_tokens.map(u64::from),None));
                }
                let item = match record.fixed_comparison {
                    Some(report) => json!({
                        "protocol": report["protocol"],
                        "status": report["status"],
                        "context_tokens": report["context_tokens"],
                        "summary": report["summary"],
                        "expected_repeats": report["expected_repeats"],
                        "weights_identity": report["samples"][0]["identity"],
                    }),
                    None => json!({"status": "legacy_or_missing"}),
                };
                results.insert(name, item);
            }
        }
        (results,rs_scorecards,costs)
    }).await.map_err(|_| "Could not read fixed benchmark data")?;
    write!(output,"\nrouting_cost_evidence={}",Value::Object(costs)).expect("writing to String");
    write!(output, "\nfixed_benchmark_v5={}", Value::Object(fixed)).expect("writing to String");
    if !rs_scorecards.is_empty(){
        write!(output,"\nrustingstrata_agent_benchmark_scorecards={}",Value::Object(rs_scorecards)).expect("writing to String");
    }
    if !mode.allows(Provider::Ollama) {
        return Ok(());
    }
    let Some(names) = metrics.installed_models() else {
        output.push_str("\nOllama unavailable");
        return Ok(());
    };
    if names.is_empty() {
        output.push_str("\nNo local models");
        return Ok(());
    }
    let store = app.clone();
    let models = names.to_vec();
    let digests = metrics.model_digests.clone();
    let version = metrics.ollama_version.clone();
    let (summaries, scorecards) = tokio::task::spawn_blocking(move || {
        Ok::<_, std::io::Error>((store.benchmarks.summaries(&models)?, store.benchmarks.agent_scorecards(&models, digests.as_ref(), version.as_ref())?))
    })
        .await
        .map_err(|_| "Could not read benchmark data")?
        .map_err(|_| "Could not read benchmark data")?;
    output.push_str("\nOllama native/legacy metrics (not cross-engine comparisons):\nmodel | weights GiB | loaded | cold ms avg | last tok/s");
    for (model, (launch, speed)) in names.iter().zip(summaries) {
        let weights = metrics
            .model_sizes
            .as_ref()
            .and_then(|sizes| sizes.get(model))
            .copied();
        let loaded = metrics.models.as_ref().map_or("?", |entries| {
            let mut matches = entries
                .iter()
                .filter(|entry| entry.name == *model)
                .peekable();
            if matches.peek().is_none() {
                return "no";
            }
            if matches.any(ollama::Model::is_pinned) {
                "pinned"
            } else {
                "yes"
            }
        });
        write!(
            output,
            "\n{model} | {} | {loaded} | {} | {}",
            number(weights.map(gib)),
            number(launch),
            number(speed)
        )
        .expect("writing to String");
    }
    if !scorecards.is_empty() {
        write!(output, "\nagent_benchmark_scorecards={}", json!(scorecards)).expect("writing to String");
    }
    Ok(())
}

// Resident snapshots are evidence, not a reservation: the queue may evict
// runners or choose another context before the task actually starts.
fn rs_resident_windows(model:&str,residency:Option<&Value>)->Option<Vec<u64>> {
    let r=residency?;
    if r["loading"].as_bool()? || r["busy"].as_u64()?!=0 {return None;}
    if r["model"].as_str()==Some(model) {
        Some(vec![r["context_tokens"].as_u64()?])
    } else if r.get("model").is_some_and(|v|v.is_null()||v.is_string()) {Some(Vec::new())}
    else {None}
}

fn fixed_rs_identity(report:&Value,current:Option<&str>)->Option<bool>{
    let recorded=report["samples"][0]["identity"]["profile_identity"][0].as_str()?;
    Some(recorded==current?)
}

pub(super) fn ollama_routing_cost(record:&benchmark::Record,metrics:&telemetry::Metrics,model:&str,context:Option<u64>,workload:Option<(u32,u32)>)->Value{
    let identity=record.fixed_comparison.as_ref().and_then(|r|{
        let recorded=&r["samples"][0]["identity"];
        Some(recorded["catalog_identity"][1].as_str()?==metrics.model_digests.as_ref()?.get(model)?.as_str()
            && recorded["version"].as_str()?==metrics.ollama_version.as_deref()?)
    });
    let residents=metrics.models.as_ref().and_then(|models|models.iter()
        .filter(|entry|entry.context_profile&&ollama::same_model(&entry.name,model))
        .map(|entry|entry.context_length).collect::<Option<Vec<_>>>());

    routing_cost(record,identity,residents,context,workload)
}

pub(super) fn rs_routing_cost(app:&App,record:&benchmark::Record,metrics:&telemetry::Metrics,model:&str,context:Option<u64>)->Value{
    let provider=Provider::RustingStrata.pi(Some(app)).ok();
    let residency=provider.as_ref().and_then(|p|app.strata_models.residency(p).ok()).and_then(|v|serde_json::to_value(v).ok());
    let current=record.fixed_comparison.as_ref().and_then(|_|provider.as_ref())
        .and_then(|p|app.strata_models.profile_identity(p,model,&metrics.gpus).ok()).map(|(id,_)|id);
    let identity=record.fixed_comparison.as_ref().and_then(|r|fixed_rs_identity(r,current.as_deref()));
    routing_cost(record,identity,rs_resident_windows(model,residency.as_ref()),context,None)
}

// A 4K native rate is not a prediction for a 128K Pi task. Only compute
// a single-request reference when the requested window matches and all
// inputs are known; never rank different task classes with invented sizes.
fn routing_cost(record:&benchmark::Record,identity:Option<bool>,residents:Option<Vec<u64>>,context:Option<u64>,workload:Option<(u32,u32)>)->Value{
    let fixed=record.fixed_comparison.as_ref().filter(|r|r["protocol"]=="benchmark_v5_fixed_4k"&&r["status"]=="complete");
    let summary=fixed.map(|r|&r["summary"]);
    let metric=|key:&str|summary.and_then(|s|{
        let value=&s[key];
        (value["samples"].as_u64()? >= 3).then_some(value["median"].as_f64()?).filter(|v|v.is_finite()&&*v>=0.0)
    });
    let load=metric("load_ready_ms");
    let prefill=metric("warm_native_prefill_tokens_per_second").filter(|v|*v>0.0);
    let decode=metric("warm_observed_decode_tokens_per_second").filter(|v|*v>0.0);
    let reuse=context.zip(residents.as_ref()).map(|(ctx,windows)|windows.contains(&ctx));
    let estimate=(||{
        if identity!=Some(true)||context!=Some(4096)||fixed.and_then(|r|r["context_tokens"].as_u64())!=Some(4096){return None;}
        let (input,output)=workload?;
        if u64::from(input)+u64::from(output)>4096{return None;}
        let prefill_ms=f64::from(input)*1000.0/prefill?;
        let decode_ms=f64::from(output)*1000.0/decode?;
        let load_ms=load?;
        Some(json!({"warm_reference_ms":prefill_ms+decode_ms,"cold_reference_ms":load_ms+prefill_ms+decode_ms,
            "selected_reference_ms":reuse.map(|reuse|prefill_ms+decode_ms+if reuse{0.0}else{load_ms}),
            "input_tokens":input,"output_tokens":output}))
    })();
    json!({"resident_managed_contexts":residents,"requested_context_tokens":context,"exact_resident_context_observed":reuse,
        "fixed_identity_matches":identity,"fixed_context_tokens":fixed.and_then(|r|r["context_tokens"].as_u64()),
        "saved_context_tokens":record.context_tokens,"saved_code_mode":record.code_mode,"saved_thinking":record.think,"pi_check":record.pi_check,
        "cold_load_median_ms":load,"warm_prefill_tokens_per_second":prefill,"warm_decode_tokens_per_second":decode,
        "fixed_measured_at_unix":fixed.and_then(|r|r["measured_at_unix"].as_u64()),
        "reference_estimate":estimate,
        "scope":"4K single-request reference only; excludes Pi/tool/review/rework, queue wait and RS process restart; no reservation or guarantee. Check current context/memory and role first."})
}

fn number(value: Option<f64>) -> String {
    value.map_or_else(|| "?".into(), |value| format!("{value:.1}"))
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1_u64 << 30) as f64
}

fn memory_pair(memory: Option<&telemetry::Memory>) -> String {
    memory.map_or_else(
        || "?".into(),
        |m| {
            format!(
                "{:.1}/{:.1}",
                gib(m.total.saturating_sub(m.used)),
                gib(m.total)
            )
        },
    )
}

// A context recommendation is a conservative memory estimate, not a promise
// from Ollama; runtime admission verifies the unload before it budgets VRAM.
#[derive(Clone, Copy)]
pub(super) struct AutoChoice {
    pub(super) tokens: Option<u32>,
    pub(super) source: &'static str,
    pub(super) reason: &'static str,
}

impl AutoChoice {
    pub(super) fn manual(tokens: Option<u32>) -> Self {
        Self { tokens, source: "manual", reason: "explicit or saved context setting" }
    }

    pub(super) fn unavailable(reason: &'static str) -> Self {
        Self { tokens: None, source: "unavailable", reason }
    }

    pub(super) fn chosen(tokens: u32, source: &'static str, reason: &'static str) -> Self {
        Self { tokens: Some(tokens), source, reason }
    }
}

fn profiled_resident_bytes(
    metrics: &telemetry::Metrics, entry: &ollama::Model, record: &benchmark::Record,
) -> Option<u64> {
    measured_profile(metrics, &entry.name, record)?
        .resident_gpu_bytes(entry.context_length?, model_weights(metrics, &entry.name)?)
}

pub(super) fn preview_reclaimable(
    app: &App, metrics: &telemetry::Metrics, model: &str, record: &benchmark::Record,
) -> u64 {
    metrics.models.as_deref().unwrap_or_default().iter()
        .filter(|entry| entry.context_profile && !entry.is_pinned())
        .map(|entry| {
            let measured = if ollama::same_model(&entry.name, model) {
                profiled_resident_bytes(metrics, entry, record)
            } else {
                app.benchmarks.get(&entry.name).ok()
                    .and_then(|record| profiled_resident_bytes(metrics, entry, &record))
            };
            measured.or(entry.size_vram).unwrap_or(0)
        }).fold(0u64, u64::saturating_add)
}

fn model_weights(metrics: &telemetry::Metrics, model: &str) -> Option<u64> {
    metrics.model_sizes.as_ref()?.get(model).copied()
}

fn measured_profile<'a>(
    metrics: &telemetry::Metrics, model: &str, record: &'a benchmark::Record,
) -> Option<&'a benchmark::MemoryProfile> {
    record.memory_profile.as_ref().filter(|profile| profile.matches(metrics, model))
}

fn gpu_available(metrics: &telemetry::Metrics, reclaimable: u64, limits: context::ResourceLimits) -> Option<u64> {
    let mut gpus = metrics.gpus.iter().filter_map(|gpu| gpu.vram.as_ref());
    let first = gpus.next()?;
    // Per-runner bytes are aggregate; never credit them to one of several GPUs.
    Some(match gpus.next() {
        None => limits.vram_available(first.total, first.used, reclaimable),
        Some(second) => [first, second].into_iter().chain(gpus)
            .map(|gpu| limits.vram_available(gpu.total, gpu.used, 0)).max().unwrap_or(0),
    })
}

pub(super) fn auto_context_estimate(
    app: &App, metrics: &telemetry::Metrics, model: &str, record: &benchmark::Record,
    estimate: &context::Estimate, slots: usize, model_slots: usize, reclaimable: u64,
) -> AutoChoice {
    let Some(maximum) = estimate.max_context_tokens else {
        return AutoChoice::unavailable("model context ceiling unknown");
    };
    let matches = |entry: &&ollama::Model| ollama::same_model(&entry.name, model);
    let loaded = metrics.models.as_deref().unwrap_or_default();
    if let Some(window) = loaded.iter().filter(matches)
        .filter(|entry| entry.is_pinned() && entry.context_profile)
        .filter_map(|entry| entry.context_length)
        .filter(|&window| window > 0 && window <= maximum)
        .max().and_then(|window| u32::try_from(window).ok())
    {
        return AutoChoice::chosen(window, "pinned", "reuse pinned context profile");
    }
    let Some(weights) = model_weights(metrics, model) else {
        return AutoChoice::unavailable("model weights unavailable in catalog");
    };
    let limits = app.resources.limits();
    let Some(available) = gpu_available(metrics, reclaimable, limits) else {
        return AutoChoice::unavailable("GPU memory telemetry unavailable");
    };
    let Some(ram)=metrics.ram.as_ref().map(|ram|limits.ram_budget(ram.total,ram.used)/model_slots.max(1) as u64) else {
        return AutoChoice::unavailable("RAM telemetry unavailable");
    };
    let daemon_slots = context::daemon_slots();
    if let Some(profile) = measured_profile(metrics, model, record)
        && slots <= daemon_slots
    {
        let gpu=context::gpu_budget(available,model_slots);
        let identity=profile.runtime_identity();
        if let Some(tokens) = profile.fit_resources(gpu,ram,weights,maximum,limits.hybrid,|tokens,v,r|{
            if limits.apply_runtime {
                app.runtime_profiles.adjust(model,&identity,tokens,record.think.as_ref(),record.code_mode,gpu,ram,v,r)
            }else{(v,r)}
        }) {
            return AutoChoice::chosen(tokens, "measured", "largest speed-approved measured context fitting both RAM and VRAM budgets");
        }
        return AutoChoice::unavailable("no speed-approved measured context fits both resource budgets; check RAM, VRAM and hybrid policy");
    }
    if ram < 512 << 20 {return AutoChoice::unavailable("insufficient RAM headroom for an unmeasured runner");}
    let Some(per_token) = estimate.auto_kv_bytes_per_token.or(estimate.bytes_per_token_f16) else {
        return AutoChoice::unavailable("no compatible measured profile and KV-cache metadata unknown");
    };
    let fixed_cache = estimate.auto_fixed_cache_bytes.unwrap_or(0);
    match context::fit_window(available, weights, per_token, fixed_cache, maximum,
        slots.max(daemon_slots), model_slots) {
        Some(tokens) => AutoChoice::chosen(tokens, "estimated", if record.memory_profile.is_some() {
            "profile identity/settings or parallel slots differ; weights + cache + workspace reserve"
        } else { "no measured profile; weights + cache + workspace reserve" }),
        None => AutoChoice::unavailable("estimated weights and cache do not fit available VRAM"),
    }
}

pub(super) async fn fresh_metrics(app: &App) -> telemetry::Metrics {
    let mut cache = app.metrics.lock().await;
    cache.invalidate();
    let metrics=cache.sample().await;
    if let Some((at,sample))=cache.peek() {
        app.runtime_profiles.observe(at,sample,app.task.borrow().active_delegation_count()>1);
    }
    metrics
}

// Call only while holding admission with no active delegations, or while
// holding an exclusive model operation. Recheck raw names and pins in Ollama.
pub(super) async fn release_idle_profiles(
    model: &str, keep_tokens: Option<u32>, keep_all_target_profiles: bool,
) -> Result<bool, String> {
    let base = context::alias(model);
    let exact = keep_tokens.map(|tokens| context::profile(model, tokens));
    tokio::task::spawn_blocking(move || {
        let loaded = ollama::running_models().ok_or("Не удалось проверить загруженные модели Ollama.")?;
        ollama::unload_idle_profiles(&loaded, |entry| {
            (keep_all_target_profiles && context::profile_base(&entry.name) == Some(base.as_str()))
                || exact.as_ref().is_some_and(|name| entry.name == *name
                    || entry.name == base && entry.context_length == keep_tokens.map(u64::from))
        })
    }).await.map_err(|error| error.to_string())?
}

pub(super) async fn select_idle_auto(
    app: &App, model: &str, slots: usize, model_slots: usize,
) -> Result<AutoChoice, String> {
    let record = model_settings(app, model)?;
    release_idle_profiles(model, None, true).await?;
    let mut metrics = fresh_metrics(app).await;
    let source = model.to_owned();
    let estimate = tokio::task::spawn_blocking(move || context::estimate_auto(&source))
        .await.ok().flatten().unwrap_or_default();

    let reclaimed = preview_reclaimable(app, &metrics, model, &record);
    let preview = auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, reclaimed);
    let keep = preview.tokens.filter(|&tokens| {
        preview.source == "pinned" || metrics.models.as_deref().unwrap_or_default().iter().any(|entry|
                entry.context_profile && ollama::same_model(&entry.name, model)
                && entry.context_length == Some(u64::from(tokens)))
    });
    if release_idle_profiles(model, keep, false).await? {
        metrics = fresh_metrics(app).await;
    }
    let reusable = keep.map_or(0, |_| preview_reclaimable(app, &metrics, model, &record));
    let actual = auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, reusable);
    if keep.is_some() && keep != actual.tokens {
        release_idle_profiles(model, None, false).await?;
        metrics = fresh_metrics(app).await;
        return Ok(auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, 0));
    }
    Ok(actual)
}

// The caller serializes plan + reservation through context_admission.
// None = defer new automatic runner while other work is active.
// An unavailable choice carries an explicit diagnostic; Pi never silently uses 4K.
pub(super) async fn plan_auto_context(
    app: &App, model: &str, slots: usize, model_slots: usize,
) -> Result<Option<AutoChoice>, String> {
    let (active, existing) = {
        let state = app.task.borrow();
        (state.active_context_profiles(), state.active_context_for_model(model))
    };
    if let Some(existing) = existing {
        // A shared active runner must keep exactly the same context profile.
        return Ok(Some(existing.map_or_else(|| AutoChoice::unavailable("active runner context unknown"),
            |tokens| AutoChoice::chosen(tokens, "active", "reuse existing active runner context"))));
    }
    if active.is_empty() {
        let choice = select_idle_auto(app, model, slots, model_slots).await?;
        // Try the full budget if a shared start cannot fit. Later automatic
        // runners still wait for real, sufficient headroom.
        if choice.tokens.is_none() && (slots > 1 || model_slots > 1) {
            return select_idle_auto(app, model, 1, 1).await.map(Some);
        }
        return Ok(Some(choice));
    }
    let metrics = fresh_metrics(app).await;
    // Don't spend free memory that another reserved runner hasn't allocated yet.
    let Some(loaded) = metrics.models.as_deref() else { return Ok(None); };
    if !active.iter().all(|(name, tokens)| loaded.iter().any(|entry|
        ollama::same_model(&entry.name, name)
        && tokens.is_none_or(|tokens| entry.context_profile && entry.context_length == Some(u64::from(tokens)))))
    {
        return Ok(None);
    }
    let occupied = active.iter().collect::<BTreeSet<_>>().len();
    let source = model.to_owned();
    let store = app.benchmarks.get(model).unwrap_or_default();
    let estimate = tokio::task::spawn_blocking(move || context::estimate_auto(&source))
        .await.ok().flatten().unwrap_or_default();
    let selected = auto_context_estimate(&app, &metrics, model, &store, &estimate, slots,
        model_slots.saturating_sub(occupied).max(1), 0);
    Ok(selected.tokens.map(|_| selected))
}

pub(super) async fn plan_queued_context(
    app: &App, model: &str, requested: Option<u32>, slots: usize, models: usize,
) -> Result<Option<AutoChoice>, String> {
    let provider = ModelRef::parse(model)?.provider;
    if provider == Provider::RustingStrata {
        if let Some(tokens) = provider.managed_context(app, model, requested)? {
            return Ok(Some(AutoChoice::manual(Some(tokens))));
        }
        let metrics = fresh_metrics(app).await;
        // Synchronous provider inventory reads do not need a Tokio runtime.
        return Ok(Some(app.strata_models.auto_context(app, model, &metrics.gpus)));
    }
    let manual = match requested {
        Some(_) => requested,
        None => model_settings(app, model)?.context_tokens,
    };
    if let Some(tokens) = manual {
        let idle = app.task.borrow().active_delegation_count() == 0;
        if idle { release_idle_profiles(model, Some(tokens), false).await?; }
        return Ok(Some(AutoChoice::manual(manual)));
    }
    plan_auto_context(app, model, slots, models).await
}

pub(super) fn memory_estimate(
    app: &App, metrics: &telemetry::Metrics,
    model: &str,
    record: &benchmark::Record,
    estimate: &context::Estimate,
    resident: Option<&ollama::Model>,
    requested_tokens: Option<u64>,
    reclaimable: u64,
) -> Value {
    let tokens = requested_tokens
        .or(record.context_tokens.map(u64::from))
        .or(estimate.configured_context_tokens)
        .or_else(|| {
            resident
                .filter(|entry| !entry.context_profile)
                .and_then(|entry| entry.context_length)
        })
        .or_else(|| {
            record
                .latest
                .as_ref()
                .and_then(|latest| latest.auto_context_tokens())
        });
    let weights = model_weights(metrics, model);
    let kv = estimate
        .bytes_per_token_f16
        .zip(tokens)
        .and_then(|(bytes, tokens)| bytes.checked_mul(tokens));
    let cache = estimate.auto_kv_bytes_per_token.or(estimate.bytes_per_token_f16).zip(tokens)
        .map(|(bytes, tokens)| bytes.saturating_mul(tokens)
            .saturating_add(estimate.auto_fixed_cache_bytes.unwrap_or(0)));
    let limits = app.resources.limits();
    let measured_pair = tokens.zip(weights).and_then(|(tokens, weights)|
        measured_profile(metrics, model, record)?.resources_at(tokens,weights,limits.hybrid));
    let measured = measured_pair.map(|(v,_)|v);
    let estimated = weights.map(|weights| context::estimated_runner_bytes(
        weights, cache.unwrap_or(0), context::daemon_slots()));
    let compute = if measured.is_some() { None } else { estimated.map(|(_, compute)| compute) };
    let required = measured.or(estimated.map(|(required, _)| required));
    let ram = metrics
        .ram
        .as_ref()
        .map(|ram| room(ram, resident.and_then(ollama::Model::ram_bytes)));
    let exact_pinned = resident.filter(|entry| entry.context_profile && entry.is_pinned()
        && entry.context_length == tokens && tokens.is_some())
        .and_then(|entry| profiled_resident_bytes(metrics, entry, record).or(entry.size_vram))
        .unwrap_or(0);
    let free = gpu_available(metrics, reclaimable.saturating_add(exact_pinned), limits);
    let vram = free.map(|bytes| context::gpu_budget(bytes, 1));
    let ram_reserve = context::RAM_HEADROOM_BYTES;
    let ram_budget=metrics.ram.as_ref().map(|ram|limits.ram_budget(ram.total,ram.used));
    let adjusted=measured_pair.map(|(v,r)|{
        if limits.apply_runtime {
            if let Some((profile,tokens))=measured_profile(metrics,model,record).zip(tokens.and_then(|t|u32::try_from(t).ok())){
                return app.runtime_profiles.adjust(model,&profile.runtime_identity(),tokens,record.think.as_ref(),record.code_mode,
                    vram.unwrap_or(0),ram_budget.unwrap_or(0),v,r);
            }
        }
        (v,r)
    });
    let runtime_rejected=adjusted.is_some_and(|(v,r)|v==u64::MAX||r==u64::MAX);
    let adjusted=adjusted.filter(|(v,r)|*v!=u64::MAX&&*r!=u64::MAX);
    let required=adjusted.map(|(v,_)|v).or(required);
    let required_ram=adjusted.map(|(_,r)|r);
    let fallback_ram = required_ram.or_else(||required.map(|bytes| bytes.saturating_sub(vram.unwrap_or(0))));
    json!({
        "context_tokens": tokens, "kv_fp16_bytes_per_token": estimate.bytes_per_token_f16,
        "weights_bytes": weights, "kv_fp16_bytes": kv, "compute_buffer_bytes": compute,
        "total_bytes_excluding_unknown_kv": required, "kv_included": measured.is_some() || cache.is_some(),
        "source": if measured.is_some() { "measured" } else { "estimated" },
        "ram_available_bytes": metrics.ram.as_ref().map(|ram| limits.ram_budget(ram.total,ram.used)), "ram_reserve_bytes": ram_reserve,
        "resource_limits":limits, "physical_ram_free_bytes":ram,
        "required_ram_bytes":required_ram, "runtime_adjusted":adjusted!=measured_pair && adjusted.is_some(),
        "runtime_rejected":runtime_rejected,
        "speed_approved":tokens.and_then(|t|measured_profile(metrics,model,record)?.speed_approved_at(t)),
        "best_gpu_vram_available_bytes": vram, "best_gpu_free_bytes": free,
        "gpu_headroom_bytes": context::GPU_HEADROOM_BYTES,
        "vram_shortfall_bytes": vram.zip(required).map(|(available, needed)| needed.saturating_sub(available)),
        "fallback_ram_bytes": fallback_ram,
        "ram_shortfall_bytes": ram_budget.zip(fallback_ram).map(|(ram, needed)| needed.saturating_sub(ram))
    })
}

fn room(memory: &telemetry::Memory, releasable: Option<u64>) -> u64 {
    memory
        .total
        .saturating_sub(memory.used.saturating_sub(releasable.unwrap_or(0)))
}

#[cfg(test)]
mod saved_chat_policy_tests {
    use super::*;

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
