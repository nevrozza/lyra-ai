//! Capability-specific extension input dispatch. Remote requests are
//! handled before any local filesystem, skill or terminal branch.
use std::{io, path::Path, time::Instant};

use serde_json::{Value, json};
use tokio::process::ChildStdin;

use crate::server::{commands, node, projects, sessions::{Call, Kind}, skills as skills_store};
use super::{Task, outcome, prepare::Policy, process::{ScopedIo, rpc_reply}, review_diff, tool_stream};

pub(super) struct Tools<'a, 'task> {
    workspace: &'a Path,
    task: Option<&'a Task<'task>>,
    policy: Policy,
    file_versions: projects::write_scope::FileVersions,
    workspace_rebound: bool,
    background: Option<ScopedIo<lyra_workspace::command::ResultBody>>,
}

impl<'a, 'task> Tools<'a, 'task> {
    pub(super) fn new(workspace: &'a Path, task: Option<&'a Task<'task>>, policy: Policy) -> Self {
        Self {
            workspace, task, policy,
            file_versions: projects::write_scope::FileVersions::default(),
            workspace_rebound: false,
            background: None,
        }
    }

    pub(super) fn has_pending_command(&self) -> bool { self.background.is_some() }

    pub(super) fn unresolved_conflicts(&self) -> Option<String> { self.file_versions.unresolved_conflicts() }

    pub(super) async fn handle(
        &mut self, event: &Value, stdin: &mut ChildStdin,
        remote_session: &mut Option<node::Session>, outcome: &mut outcome::State,
        tool_stream: &mut tool_stream::Stream,
        log: impl Fn(Kind, &str, &str, Option<&'static str>),
    ) -> Result<(), String> {
        // Synthetic benchmark tools execute in their fixture extension.
        // No real workspace/terminal bridge is available to a benchmark.
        let Some(task) = self.task else {
            return Err("Unexpected workspace RPC during a synthetic benchmark".into());
        };
        let workspace = self.workspace;
        let Policy { text_only, reviewing, remote, native_checks, native_builds, .. } = self.policy;
        let project = task.project;
        let trace = task.trace;
        let purpose = if reviewing { commands::Purpose::Review } else { commands::Purpose::Work };
        let command_owner = project.and_then(|project| project.session_id.map(|chat_id| commands::ChatOwner {
            project_id: project.project.id,
            chat_id,
        }));
        let skills = task.skills;
        let work_mode = !text_only;
        match event["title"].as_str() {
            Some("lyra:finish-task") if work_mode =>
            {
                let id = event["id"].as_str().ok_or("Missing Pi completion request ID")?;
                let request = event["placeholder"].as_str().ok_or("Missing Pi completion request")?;
                let result = match outcome.work_progress.confirm(request) {
                    Ok(()) => {
                        log(Kind::Tool, "finish_task", outcome.work_progress.confirmation_summary.as_deref().unwrap_or_default(), Some("ok"));
                        json!({"ok": true, "status": outcome.work_progress.confirmation_status})
                    }
                    Err(error) => json!({"ok": false, "message": error}),
                };
                rpc_reply(stdin, id, result).await?;
            }
            _ if remote => {
                let id = event["id"].as_str().ok_or("Missing remote tool request ID")?;
                let raw = event["placeholder"].as_str().unwrap_or_default();
                let result = if event["title"] == "lyra:remote-file" && !text_only {
                    let request: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
                    let tool = request["tool"].as_str().unwrap_or_default();
                    if !node::permitted_tool(tool, reviewing, native_checks, native_builds) || (tool=="prepare_write"&&!remote_session.as_ref().is_some_and(|s|s.prepare_write)) || (tool=="load_skill"&&!remote_session.as_ref().is_some_and(|s|s.client_skills)) || (matches!(tool,"list_mcp_tools"|"call_mcp_tool")&&!remote_session.as_ref().is_some_and(|s|s.client_mcp)) {
                        json!({"ok":false,"message":"COMPUTE_ONLY: remote capability denied"})
                    } else {
                        let session = remote_session.as_mut().ok_or("Remote session unavailable")?;
                        match session.request(request).await {
                            Ok(mut result) => {
                                outcome.work_progress.record_guarded_success(raw);
                                result["ok"] = json!(true);
                                result
                            }
                            Err(error) if !session.usable() => return Err(format!("Remote connection lost or access revoked; inspect actual files and any running native checks. Do not retry until the workspace owner confirms access: {error}")),
                            Err(error) => json!({"ok":false,"message":error.to_string()}),
                        }
                    }
                } else {
                    json!({"ok":false,"message":"COMPUTE_ONLY: desktop tools are disabled"})
                };
                rpc_reply(stdin, id, result).await?;
            }
            Some("lyra:load-skill") if !text_only =>
            {
                let id = event["id"].as_str().ok_or("Missing Pi skill request ID")?;
                let request = event["placeholder"].as_str().ok_or("Missing Pi skill request")?;
                let result = (|| -> Result<Value, String> {
                    let args: Value = serde_json::from_str(request).map_err(|error| error.to_string())?;
                    let name = args["name"].as_str().ok_or("Use the exact skill name")?;
                    let path = skills_store::selected_manifest(skills, name)?;
                    let read_request = json!({
                        "path": path,
                        "offset": args["offset"],
                        "limit": args["limit"],
                    });
                    let mut data = self.file_versions.read(workspace, &read_request.to_string())
                        .map_err(|error| error.to_string())?;
                    data["name"] = json!(name);
                    data["path"] = json!(path);
                    data["directory"] = json!(path.parent());
                    Ok(data)
                })();
                let result = match result {
                    Ok(mut data) => { data["ok"] = json!(true); data },
                    Err(error) => json!({"ok": false, "message": error}),
                };
                rpc_reply(stdin, id, result).await?;
            }
            Some("lyra:guarded-file") if !text_only && !reviewing =>
            {
                let id = event["id"].as_str().ok_or("Missing Pi file request ID")?;
                let request = event["placeholder"].as_str().ok_or("Missing Pi file request")?;
                let app = trace.app();
                let bridge_started = Instant::now();
                let (is_read, call_id) = {
                    let metadata = serde_json::from_str::<Value>(request).unwrap_or(Value::Null);
                    (metadata["tool"] == "read", metadata["tool_call_id"].as_str().map(str::to_owned))
                };
                let result = if is_read
                {
                    self.file_versions.read(workspace, request)
                } else {
                    let project = project.ok_or("Saved project required for guarded mutation")?;
                    app.projects.guarded_mutation(
                        project, skills, &mut self.file_versions, request,
                        |path| {
                            #[cfg(windows)]
                            crate::server::managed_runtime::guard_agent_mutation(path)?;
                            let mut result = Err("FILE_LOCKED: delegation unavailable".to_owned());
                            app.task.send_if_modified(|snapshot| {
                                result = snapshot.claim_file(task.delegation, path);
                                matches!(result, Ok(true))
                            });
                            result.map_err(io::Error::other)
                        },
                        |path| { app.task.send_if_modified(|snapshot| snapshot.release_file(task.delegation, path)); },
                    ).map(|bound| {
                        if let Some(folder) = bound {
                            self.workspace_rebound = true;
                            app.task.send_modify(crate::run::Snapshot::projects_changed);
                            json!({"workspace_bound": folder})
                        } else { json!({}) }
                    })
                };
                let result = match result {
                    Ok(mut data) => {
                        outcome.work_progress.record_guarded_success(request);
                        data["ok"] = json!(true);
                        data
                    },
                    Err(error) => json!({"ok": false, "message": error.to_string()}),
                };
                rpc_reply(stdin, id, result).await?;
                if let Some(call_id) = call_id.as_deref() {
                    tool_stream.record_bridge(call_id, bridge_started.elapsed());
                }
            }
            Some("lyra:run-command") if !text_only =>
            {
                let id = event["id"]
                    .as_str()
                    .ok_or("Missing Pi command request ID")?;
                let command = event["placeholder"].as_str().ok_or("Missing Pi command")?;
                let result = if self.workspace_rebound {
                    json!({"status": "error", "message": "WORKSPACE_CHANGED: finish this run and continue with the new project workspace."})
                } else if self.background.is_some() {
                    json!({"status": "busy", "message": "Collect the background command first, or use read_review_diff."})
                } else {
                    serde_json::to_value(
                        commands::run(trace, workspace, command, command_owner, purpose)
                            .await,
                    )
                    .map_err(|error| error.to_string())?
                };
                rpc_reply(stdin, id, result).await?;
            }
            _ if reviewing && !text_only => {
                let id = event["id"]
                    .as_str()
                    .ok_or("Missing Pi review tool request ID")?;
                let argument = event["placeholder"].as_str().unwrap_or_default();
                let result = match event["title"].as_str() {
                    Some("lyra:review-resources") => {
                        let app = trace.app();
                        let metrics = crate::server::runtime::sample_metrics(app, true).await;
                        json!({
                            "cpu_percent": metrics.cpu_percent, "ram": metrics.ram,
                            "gpus": metrics.gpus, "loaded_models": metrics.models,
                        })
                    }
                    Some("lyra:start-background-command") if self.background.is_none() => {
                        let trace =
                            Call::untracked(trace.app_handle());
                        let workspace = workspace.to_path_buf();
                        let command = argument.to_owned();
                        self.background = Some(ScopedIo::new(tokio::spawn(async move {
                            commands::run(&trace, &workspace, &command, command_owner, commands::Purpose::Review).await
                        })));
                        json!({"status": "pending", "message": "Command submitted through Lyra. Collect the result with wait_background_command."})
                    }
                    Some("lyra:start-background-command") => {
                        json!({"status": "busy", "message": "Collect the previous background result first."})
                    }
                    Some("lyra:wait-background-command") => {
                        if let Some(command) = &mut self.background {
                            let result = command.wait()
                                .await
                                .map_err(|error| error.to_string())?;
                            self.background = None;
                            serde_json::to_value(result)
                                .map_err(|error| error.to_string())?
                        } else {
                            json!({"status": "error", "message": "No background command to collect."})
                        }
                    }
                    Some("lyra:read-review-diff") => {
                        review_diff::read(workspace, argument).await
                    }
                    _ => return Ok(()),
                };
                rpc_reply(stdin, id, result).await?;
            }
            _ => {}
        }
        Ok(())
    }
}
