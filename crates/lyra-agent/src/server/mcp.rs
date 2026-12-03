use std::{fmt::Write, sync::Arc};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ollama, run::AiAction};

use super::{
    App,
    execution,
    tool_output::ToolOutput,
    model_inspection::{Inspect, inspect},
    models::{start_model_action, save_description},
    projects,
    providers::{ModelRef, Provider},
    sessions::Call,
};

use lyra_protocol::orchestrator_skill;
use lyra_protocol::mcp::{compute_instructions, metadata, version_supported};
use lyra_protocol::mcp::{compute_tool, rpc_error};
#[cfg(test)]
use lyra_protocol::mcp::tools;
pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/mcp", post(handle))
}

pub(super) fn validate_compute_call(compute: &super::node::Compute, name: &str, args: &Value) -> Result<(), String> {
    if !compute_tool(name) {
        return Err("COMPUTE_ONLY: tool unavailable on the compute server".into());
    }
    if matches!(name, "inspect" | "get_orchestrator_skill" | "list_projects") { return Ok(()); }
    let input = if name == "enqueue_and_wait" { &args["batch"] } else { args };
    if !input["project_id"].as_u64().is_some_and(|id| compute.has_root(id)) {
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
            .is_ok_and(version_supported)
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }

    match dispatch(app, message).await {
        Some(reply) => Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Transport-neutral JSON-RPC dispatch. Authentication, peer/origin checks
/// and transport version headers are the adapter's responsibility. The
/// Compute-only tool and project restrictions remain inside this dispatcher.
pub(super) async fn dispatch(app: Arc<App>, message: Value) -> Option<Value> {
    let id = message.get("id");
    let method = message["method"].as_str();
    if message["jsonrpc"] != "2.0"
        || method.is_none()
        || id.is_some_and(|id| !id.is_string() && !id.is_number())
    {
        return rpc_error(&Value::Null, -32600, "Invalid request");
    }
    let Some(id) = id else {
        return None;
    };
    let params = &message["params"];
    if let Some(reply) = metadata(&message, app.compute.is_some(), || {
        if let Some(compute) = &app.compute {
            compute_instructions(&format!("COMPUTE_ONLY: {} authorized projects on Node {}. Configured Pi isolation: {} (runtime startup may still fail).",
                compute.roots.read().expect("compute roots").len(), compute.alias, compute.pi_isolation()))
        } else { orchestrator_skill::INSTRUCTIONS.to_owned() }
    }) { return Some(reply); }
    let result = match method.unwrap_or_default() {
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
                Some(Value::String(value)) if projects::is_session_id(&value) => Some(value),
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
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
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
            super::benchmark_runner::start_ordered_benchmark_batch(app, models.clone(), None, false).await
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
            match super::benchmark_runner::start_code_mode_comparison(app, model.clone(), None,request.scenarios).await {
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
            return execution::run_pi(
                app,
                arguments(args)?,
                trace,
                projects::MessageOrigin::Orchestrator,
                None,
            )
            .await.map(ToolOutput::from);
        }
        "list_projects" => {
            let _: NoArguments = arguments(args)?;
            project_result(projects::work(app, |app| {
                let catalog = app.projects.catalog_summary()?;
                let mut value = serde_json::to_value(catalog)
                    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                if let Some(compute) = &app.compute {
                    if let Some(projects) = value["projects"].as_array_mut() {
                        let roots = compute.roots.read().expect("compute roots");
                        projects.retain(|project| project["id"].as_u64().is_some_and(|id| roots.contains_key(&id)));
                        for project in projects {
                            let root = &roots[&project["id"].as_u64().expect("authorized project ID")];
                            project["name"] = json!(root.name);
                            project["remote_workspace"] = json!({"device": compute.alias, "id":root.id, "name":root.name, "root":root.root, "terminal": false, "pi_isolation": compute.pi_isolation()});
                            if let Some(sessions) = project["sessions"].as_array_mut() {
                                for session in sessions {
                                    if let Some(object) = session.as_object_mut() { object.remove("folder"); }
                                }
                            }
                        }
                    }
                }
                value["execution_nodes"] = projects::execution_nodes(app);
                Ok(value)
            }).await)
        }
        "save_project" => {
            let input = arguments(args)?;
            project_result(projects::admitted_work(app, |app| projects::save_project(app, input)).await)
        }
        "create_project_session" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| projects::add_session(app, input)).await)
        }
        "set_project_session_settings" => {
            let input = arguments(args)?;
            project_result(
                projects::admitted_work(app, |app| projects::set_session_settings(app, input)).await,
            )
        }
        "get_project_session_mode" => {
            let input = arguments(args)?;
            project_result(projects::work(app, |app| app.projects.session_mode(input)).await)
        }
        "set_project_session_mode" => {
            let input = arguments(args)?;
            project_result(projects::admitted_work(app, |app| projects::set_session_mode(app, input)).await)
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
            project_result(projects::admitted_work(app, |app| projects::set_archive(app, input)).await)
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
    start_model_action(
        app,
        model.clone(),
        request.action,
        None,
        Some(AiAction::Model(request.action)),
    )
    .await.map_err(|(_, error)| error)?
    .await.map_err(|_| "Lyra model operation failed")??;
    let action = match request.action {
        ollama::ModelAction::Load => "load",
        ollama::ModelAction::Pin => "pin",
        ollama::ModelAction::Unpin => "unpin",
        ollama::ModelAction::Unload => "unload",
    };
    Ok(format!("model={model} action={action} ok"))
}

#[cfg(test)]
mod saved_chat_policy_tests {
    use super::*;
    use crate::{benchmark, server::model_inspection::routing_cost};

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
