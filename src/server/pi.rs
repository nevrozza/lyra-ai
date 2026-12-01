use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use crate::{benchmark::{CodeModeSample, tasks::{Fixture,Scenario}}, ollama, run::ContextNotice};

use super::{
    commands, projects, providers::{PiProvider, Provider},
    sessions::{Call, Kind},
};

mod prepare;
use prepare::TemporaryDirectory;

mod outcome;
pub(super) use outcome::{Reply, WorkProgress};

mod process;
use process::{Process, ScopedIo, rpc_reply, rpc_send};

mod review_diff;
mod tool_stream;

#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Role {
    Implement,
    Fix,
    Review,
}

impl Role {
    pub(super) fn skill_name(self) -> &'static str {
        match self {
            Self::Implement => "lyra-implement",
            Self::Fix => "lyra-fix",
            Self::Review => "lyra-review",
        }
    }

    fn instructions(self, skill_enabled: bool) -> io::Result<&'static str> {
        if !skill_enabled {
            // Keep the task role contract and tool restrictions independent of optional skill text.
            return Ok(match self {
                Self::Implement => "Implement the assigned task within its scope. Preserve existing contracts; for a new project, build and save a working core scenario first. Follow the approved specification and report unmet criteria.",
                Self::Fix => "Verify and correct the assigned finding within its scope. Report changed paths and checks.",
                Self::Review => "Review without editing files. For material criteria, report the verification method, evidence and outcome; distinguish confirmed defects from unverified behavior. Do not claim a runtime or visual check from source inspection alone. Use the requested verdict format.",
            });
        }
        let manifest = match self {
            Self::Implement => super::skills::IMPLEMENT,
            Self::Fix => super::skills::FIX,
            Self::Review => super::skills::REVIEW,
        };
        super::skills::split_frontmatter(manifest)
            .map(|(_, body)| body)
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Некорректный служебный скилл Pi: {error}"),
                )
            })
    }
}

pub(super) struct Task<'a> {
    pub(super) trace: &'a Call,
    pub(super) skills: &'a [PathBuf],
    pub(super) agents_file: &'a Path,
    pub(super) project: Option<&'a projects::Task>,
    pub(super) origin: projects::MessageOrigin,
    pub(super) request_id: Option<&'a str>,
    pub(super) text_only: bool,
    pub(super) model: &'a str,
    pub(super) provider: &'a PiProvider,
    pub(super) delegation: u64,
    pub(super) context_window: Option<u32>,
    pub(super) context_description: &'a str,
    pub(super) think: Option<&'a ollama::Think>,
    pub(super) code_mode: bool,
    pub(super) role: Option<Role>,
    pub(super) role_skill_enabled: bool,
}

pub(super) async fn check_on_provider(model: &str, context_tokens: Option<u32>, think: Option<&ollama::Think>, provider: &PiProvider) -> Result<bool, String> {
    let nonce = nonce();
    let directory = TemporaryDirectory::new("check")
        .map_err(|error| format!("Не удалось создать папку проверки Pi: {error}"))?;
    let workspace = directory.0.join("workspace");
    tokio::fs::create_dir(&workspace)
        .await
        .map_err(|error| format!("Не удалось подготовить папку проверки Pi: {error}"))?;
    tokio::fs::write(
        workspace.join("input.txt"),
        format!("id={nonce}\nstatus=pending"),
    )
    .await
    .map_err(|error| format!("Не удалось создать тестовый файл Pi: {error}"))?;
    let config = directory.0.join("config");
    let reply = tokio::time::timeout(
        Duration::from_secs(300),
        run_inner(
            &workspace,
            model,
            "Use the read tool to read input.txt. Use the write tool to copy its contents exactly into result.txt. Then use the edit tool on result.txt to replace status=pending with status=passed. Reply Done when finished.",
            &config,
            context_tokens,
            None,Some(false),None,Some(BenchmarkRun{think,scenario:None,provider}),
        ),
    )
    .await
    .map_err(|_| "Проверка Pi превысила 300 секунд".to_owned())??;
    if matches!(reply.stop_reason.as_deref(), Some("error" | "aborted")) {
        return Err(reply.error.unwrap_or_else(|| "Pi прервал проверку".into()));
    }
    if reply.error.is_some() || reply.truncated || reply.successful_file_tools != [true; 3] {
        return Ok(false);
    }
    let result = match tokio::fs::read_to_string(workspace.join("result.txt")).await {
        Ok(result) => result,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(format!(
                "Не удалось прочитать результат проверки Pi: {error}"
            ));
        }
    };
    Ok(result.trim_end_matches(['\r', '\n']).replace("\r\n", "\n")
        == format!("id={nonce}\nstatus=passed"))
}

// Both arms receive identical fixtures, context and tools except Code Mode.
pub(super) async fn compare_on_provider(model:&str,tokens:u32,enabled:bool,seed:u64,scenario:Scenario,think:Option<&ollama::Think>,provider:&PiProvider)->CodeModeSample{
    let fixture=Fixture::new(scenario,seed);
    let checks_total=fixture.total();
    let started=Instant::now();
    let result=tokio::time::timeout(Duration::from_secs(180),async{
        let directory=TemporaryDirectory::new("agent-check").map_err(|e|e.to_string())?;
        let workspace=directory.0.join("workspace");
        tokio::fs::create_dir(&workspace).await.map_err(|e|e.to_string())?;
        for (path,contents) in &fixture.files{tokio::fs::write(workspace.join(path),contents).await.map_err(|e|e.to_string())?;}
        let prompt=format!("{}\nCall finish_task directly with your actual outcome before the final answer. The evaluator performs hidden checks after the run; do not claim unavailable runtime checks.",fixture.prompt);
        let reply=run_inner(&workspace,model,&prompt,&directory.0.join("config"),Some(tokens),None,Some(enabled),scenario.is_mcp().then_some(seed),Some(BenchmarkRun{think,scenario:Some(scenario),provider})).await?;
        let source=if let Some(file)=fixture.result_file(){tokio::fs::read_to_string(workspace.join(file)).await.unwrap_or_default()}else{reply.text.clone()};
        let verification=fixture.evaluate(&source);
        let checks_passed=verification.passed;
        let used_tools=if scenario.is_mcp(){reply.agent_usage.successful_mcp_calls>0}else{reply.successful_file_tools[0]||reply.agent_usage.nested_calls>0};
        let confirmed=reply.work_progress.as_ref().is_some_and(|w|w.confirmation_status=="completed");
        let failure_kind=if reply.context_overflow{Some("context_exhausted")}
            else if reply.stop_reason.as_deref()==Some("length"){Some("output_limit")}
            else if reply.error.is_some(){Some("runtime_error")}
            else if reply.truncated || reply.stop_reason.as_deref()!=Some("stop"){Some("incomplete")}
            else if reply.observed_context_tokens != Some(u64::from(tokens)){Some("context_mismatch")}
            else if !used_tools{Some("missing_tool_evidence")}
            else if !confirmed{Some("missing_confirmation")}
            else if scenario.is_code() && !(reply.successful_file_tools[1]||reply.successful_file_tools[2]){Some("missing_tool_evidence")}
            else {verification.failure};
        let passed=failure_kind.is_none() && checks_passed==checks_total;
        let error=reply.error.or_else(||failure_kind.map(|kind|format!("{kind}: {checks_passed}/{checks_total}; tool evidence: {used_tools}")));
        let answer_preview=Some(source[..source.floor_char_boundary(8192)].to_owned());
        let answer_format=verification.format.map(|format| match format {
            crate::benchmark::tasks::AnswerFormat::Json => "json".to_owned(),
            crate::benchmark::tasks::AnswerFormat::FencedJson => "fenced_json".to_owned(),
        });
        Ok::<_,String>((passed,checks_passed,reply.agent_usage,reply.observed_context_tokens,error,answer_preview,answer_format,failure_kind.map(str::to_owned)))
    }).await;
    let elapsed_ms=u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match result{
        Ok(Ok((passed,checks_passed,usage,observed_context_tokens,error,answer_preview,answer_format,failure_kind)))=>CodeModeSample{passed,elapsed_ms,observed_context_tokens,usage:Some(usage),error,checks_passed,checks_total,memory:None,answer_preview,answer_format,failure_kind},
        other=>{
            let (error,kind)=match other{Ok(Err(e))=>(e,"runtime_error"),_=>("Agent comparison timed out after 180 seconds".into(),"timeout")};
            CodeModeSample{passed:false,elapsed_ms,observed_context_tokens:None,usage:None,error:Some(error),checks_passed:0,checks_total,memory:None,answer_preview:None,answer_format:None,failure_kind:Some(kind.into())}
        },
    }
}

fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub(super) async fn run(
    workspace: &Path,
    model: &str,
    prompt: &str,
    config: &Path,
    context_tokens: Option<u32>,
    task: Option<Task<'_>>,
) -> Result<Reply, String> {
    run_inner(workspace, model, prompt, config, context_tokens, task, None, None, None).await
}

#[derive(Clone, Copy)]
struct BenchmarkRun<'a>{think:Option<&'a ollama::Think>,scenario:Option<Scenario>,provider:&'a PiProvider}

async fn run_inner(
    workspace: &Path, model: &str, prompt: &str, config: &Path,
    context_tokens: Option<u32>, task: Option<Task<'_>>, benchmark_code_mode: Option<bool>, benchmark_mcp_seed: Option<u64>, benchmark_run: Option<BenchmarkRun<'_>>,
) -> Result<Reply, String> {
    let project = task.as_ref().and_then(|task| task.project);
    let remote = task.as_ref().and_then(|task| task.trace.app().compute.as_ref());
    let protected_runtime = remote.map(|compute| &compute.pi_runtime);
    let _remote_slot = if let Some(compute) = remote {
        Some(compute.slot.try_lock().map_err(|_| "Remote workspace is busy; wait for its current task")?)
    } else { None };
    let remote_root = if let Some(compute) = remote {
        let project = project.filter(|project| project.project.folders.is_empty())
            .ok_or("COMPUTE_ONLY: invalid remote project binding")?;
        Some(compute.roots.get(&project.project.id).ok_or("COMPUTE_ONLY: remote project not authorized")?)
    } else { None };
    let mut remote_session = if let Some(compute) = remote {
        if task.as_ref().is_some_and(|task| task.text_only) {
            None
        } else {
            Some(compute.connect(project.expect("validated remote project").project.id, task.as_ref().is_some_and(|task| matches!(task.role, Some(Role::Review)))).await.map_err(|error| format!("Remote workspace unavailable; verify the laptop owner has enabled Node access and the project is still authorized: {error}"))?)
        }
    } else { None };
    let mut prepared = prepare::prepare(model, config, context_tokens, task.as_ref(),
        protected_runtime, &mut remote_session, benchmark_code_mode, benchmark_mcp_seed, benchmark_run).await?;
    let prepare::Policy { text_only, reviewing, mcp_enabled, native_checks, native_builds, .. } = prepared.policy;
    let trace = task.as_ref().map(|task| task.trace);
    let commands = trace;
    let command_owner = project.and_then(|project| project.session_id.map(|chat_id| commands::ChatOwner {
        project_id: project.project.id,
        chat_id,
    }));
    let skills = task.as_ref().map_or(&[][..], |task| task.skills);
    let mut file_versions = projects::write_scope::FileVersions::default();
    let mut workspace_rebound = false;
    let context_window = prepared.context_window;
    let child = prepared.spawn(workspace, task.as_ref(), benchmark_code_mode.is_some(), benchmark_run)
        .map_err(|error| format!("Could not start Pi: {error}"))?;
    let mut process = Process::new(child, mcp_enabled, prepared.protected_run.is_some(),
        commands.is_some() || benchmark_run.is_some(), prompt)?;
    let log = |kind, title: &str, text: &str, status| {
        if let Some(trace) = trace {
            trace.event(kind, title, text, status);
        }
    };
    log(
        Kind::Pi,
        "Pi",
        &remote_root.map(|root| root.root.clone()).unwrap_or_else(|| workspace.display().to_string()),
        Some("running"),
    );
    let work_mode = commands.is_some() && !text_only;
    let mut outcome = outcome::State::new(
        task.as_ref().map(|task| task.context_description.to_owned()).unwrap_or_default(),
        context_window,
    );
    let mut ready = commands.is_none() && benchmark_run.is_none();
    let mut legacy_rpc = false;
    let mut background = None::<ScopedIo<commands::ResultBody>>;
    let mut first_thinking_delta = true;
    let mut history_dirty = false;
    let mut tool_stream = tool_stream::Stream::default();
    let publish_tools = |stream: &tool_stream::Stream| {
        if let Some(task) = &task {
            let tools = stream.live();
            task.trace.app().task.send_if_modified(|snapshot| snapshot.set_chat_tools(task.delegation, tools));
        }
    };
    while let Some(event) = process.next_event(ready).await? {
        // Pi can emit message_end before appending the message to its session.
        // The next lifecycle event is emitted after that append has completed.
        let event_type = event["type"].as_str();
        if history_dirty
            && matches!(
                event_type,
                Some("message_start" | "tool_execution_start" | "turn_end" | "agent_end")
            )
        {
            history_dirty = false;
            if let Some(task) = &task {
                task.trace.app().task.send_if_modified(|snapshot| {
                    snapshot.chat_history_changed(task.delegation)
                });
            }
        }
        if event_type == Some("message_end")
            && matches!(
                event["message"]["role"].as_str(),
                Some("user" | "assistant" | "toolResult")
            )
        {
            history_dirty = true;
        }
        match event_type {
            Some("lyra_inference_request") if prepared.inference.is_some() => {
                let response = prepared.inference.as_mut().expect("protected inference broker").handle(&event).await?;
                rpc_send(process.stdin(), response).await?;
            }
            Some("auto_compaction_start") => {
                report_context(task.as_ref(), ContextNotice::Compacting)
            }
            Some("auto_compaction_end") if event["result"].is_object() => {
                report_context(task.as_ref(), ContextNotice::Compacted);
            }
            Some("auto_compaction_end") => report_context(task.as_ref(), ContextNotice::NearLimit),
            Some("extension_ui_request") if commands.is_some() || benchmark_run.is_some() => {
                let stdin = process.stdin();
                match event["method"].as_str() {
                    Some("notify") if mcp_enabled && event["message"].as_str().is_some_and(|message|
                        message.starts_with("MCP servers need attention:") || message.starts_with("MCP failed to load:")) =>
                    {
                        log(Kind::Pi, "MCP", "Не удалось подключить один или несколько серверов MCP. Проверьте настройки сервера.", Some("error"));
                    }
                    Some("notify") if mcp_enabled && event["message"] == "MCP servers are still connecting; their tools become available once connected." =>
                    {
                        log(Kind::Pi, "MCP", "Серверы MCP ещё подключаются.", Some("running"));
                    }
                    Some("notify") if mcp_enabled && event["message"].as_str().is_some_and(|message| message.starts_with("lyra:mcp-tools:")) =>
                    {
                        let names = event["message"].as_str().unwrap_or_default().trim_start_matches("lyra:mcp-tools:");
                        log(Kind::Pi, "MCP", names, Some("ok"));
                    }
                    Some("notify") if event["message"].as_str().is_some_and(|message| message.starts_with("lyra:tools-error:")) => {
                        return Err(event["message"].as_str().unwrap_or_default().trim_start_matches("lyra:tools-error:").to_owned());
                    }
                    Some("notify") if event["message"].as_str().is_some_and(|message| message.starts_with("lyra:active-tools:")) => {
                        log(Kind::Pi, "Active tools", event["message"].as_str().unwrap_or_default().trim_start_matches("lyra:active-tools:"), Some("ok"));
                    }
                    Some("notify") if event["message"].as_str().is_some_and(|message| message.starts_with("lyra:tool-rpc:")) => {
                        if let Some(raw) = event["message"].as_str().and_then(|message| message.strip_prefix("lyra:tool-rpc:"))
                            && let Ok(value) = serde_json::from_str::<Value>(raw)
                            && let (Some(id), Some(ms)) = (value["id"].as_str(), value["ms"].as_u64())
                        {
                            tool_stream.record_rpc(id, ms);
                        }
                    }
                    Some("notify") if event["message"].as_str().is_some_and(|message| message.starts_with("lyra:provider-request:")) => {
                        let raw = event["message"].as_str().unwrap_or_default().trim_start_matches("lyra:provider-request:");
                        if let Ok(value) = serde_json::from_str::<Value>(raw) {
                            outcome.provider_request(value);
                            log(Kind::Pi, "Provider request limits (hook)", raw, None);
                        }
                    }
                    Some("notify") if event["message"] == "lyra:context-near-limit" => {
                        report_context(task.as_ref(), ContextNotice::NearLimit);
                    }
                    Some("notify") if event["message"] == "lyra:context-compacting" => {
                        report_context(task.as_ref(), ContextNotice::Compacting);
                    }
                    Some("notify") if event["message"] == "lyra:context-compacted" => {
                        report_context(task.as_ref(), ContextNotice::Compacted);
                    }
                    Some("notify")
                        if !ready
                            && matches!(
                                event["message"].as_str(),
                                Some("lyra:commands-ready" | "lyra:commands-ready-legacy")
                            ) =>
                    {
                        legacy_rpc = event["message"] == "lyra:commands-ready-legacy";
                        rpc_send(
                            stdin,
                            json!({"id": "task", "type": "prompt", "message": prompt}),
                        )
                        .await?;
                        ready = true;
                    }
                    Some("input")
                        if ready && work_mode && event["title"] == "lyra:finish-task" =>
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
                    Some("input") if ready && remote.is_some() => {
                        let id = event["id"].as_str().ok_or("Missing remote tool request ID")?;
                        let raw = event["placeholder"].as_str().unwrap_or_default();
                        let result = if event["title"] == "lyra:remote-file" && !text_only {
                            let request: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
                            let tool = request["tool"].as_str().unwrap_or_default();
                            if !super::node::permitted_tool(tool, reviewing, native_checks, native_builds) {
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
                    Some("input")
                        if ready && !text_only && event["title"] == "lyra:load-skill" =>
                    {
                        let id = event["id"].as_str().ok_or("Missing Pi skill request ID")?;
                        let request = event["placeholder"].as_str().ok_or("Missing Pi skill request")?;
                        let result = (|| -> Result<Value, String> {
                            let args: Value = serde_json::from_str(request).map_err(|error| error.to_string())?;
                            let name = args["name"].as_str().ok_or("Use the exact skill name")?;
                            let path = super::skills::selected_manifest(skills, name)?;
                            let read_request = json!({
                                "path": path,
                                "offset": args["offset"],
                                "limit": args["limit"],
                            });
                            let mut data = file_versions.read(workspace, &read_request.to_string())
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
                    Some("input")
                        if ready && !text_only && !reviewing
                            && event["title"] == "lyra:guarded-file" =>
                    {
                        let id = event["id"].as_str().ok_or("Missing Pi file request ID")?;
                        let request = event["placeholder"].as_str().ok_or("Missing Pi file request")?;
                        let task = task.as_ref().ok_or("Missing file delegation")?;
                        let app = task.trace.app();
                        let bridge_started = Instant::now();
                        let (is_read, call_id) = {
                            let metadata = serde_json::from_str::<Value>(request).unwrap_or(Value::Null);
                            (metadata["tool"] == "read", metadata["tool_call_id"].as_str().map(str::to_owned))
                        };
                        let result = if is_read
                        {
                            file_versions.read(workspace, request)
                        } else {
                            let project = project.ok_or("Saved project required for guarded mutation")?;
                            app.projects.guarded_mutation(
                                project, skills, &mut file_versions, request,
                                |path| {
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
                                    workspace_rebound = true;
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
                    Some("input")
                        if ready
                            && !text_only
                            && event["title"] == "lyra:run-command" =>
                    {
                        let id = event["id"]
                            .as_str()
                            .ok_or("Missing Pi command request ID")?;
                        let command = event["placeholder"].as_str().ok_or("Missing Pi command")?;
                        let result = if workspace_rebound {
                            json!({"status": "error", "message": "WORKSPACE_CHANGED: finish this run and continue with the new project workspace."})
                        } else if background.is_some() {
                            json!({"status": "busy", "message": "Collect the background command first, or use read_review_diff."})
                        } else {
                            serde_json::to_value(
                                commands::run(commands.expect("command trace"), workspace, command, command_owner)
                                    .await,
                            )
                            .map_err(|error| error.to_string())?
                        };
                        rpc_reply(stdin, id, result).await?;
                    }
                    Some("input") if ready && reviewing => {
                        let id = event["id"]
                            .as_str()
                            .ok_or("Missing Pi review tool request ID")?;
                        let argument = event["placeholder"].as_str().unwrap_or_default();
                        let result = match event["title"].as_str() {
                            Some("lyra:review-resources") => {
                                let app = commands.expect("command trace").app();
                                let mut cache = app.metrics.lock().await;
                                cache.invalidate();
                                let metrics = cache.sample().await;
                                json!({
                                    "cpu_percent": metrics.cpu_percent, "ram": metrics.ram,
                                    "gpus": metrics.gpus, "loaded_models": metrics.models,
                                })
                            }
                            Some("lyra:start-background-command") if background.is_none() => {
                                let trace =
                                    Call::untracked(commands.expect("command trace").app_handle());
                                let workspace = workspace.to_path_buf();
                                let command = argument.to_owned();
                                background = Some(ScopedIo::new(tokio::spawn(async move {
                                    commands::run(&trace, &workspace, &command, command_owner).await
                                })));
                                json!({"status": "pending", "message": "Command submitted through Lyra. Collect the result with wait_background_command."})
                            }
                            Some("lyra:start-background-command") => {
                                json!({"status": "busy", "message": "Collect the previous background result first."})
                            }
                            Some("lyra:wait-background-command") => {
                                if let Some(command) = &mut background {
                                    let result = command.wait()
                                        .await
                                        .map_err(|error| error.to_string())?;
                                    background = None;
                                    serde_json::to_value(result)
                                        .map_err(|error| error.to_string())?
                                } else {
                                    json!({"status": "error", "message": "No background command to collect."})
                                }
                            }
                            Some("lyra:read-review-diff") => {
                                review_diff::read(workspace, argument).await
                            }
                            _ => continue,
                        };
                        rpc_reply(stdin, id, result).await?;
                    }
                    _ => {}
                }
            }
            Some("response") if event["id"] == "task" && event["success"] == false => {
                return Err(format!(
                    "Pi rejected the task: {}",
                    event["error"].as_str().unwrap_or("unknown error")
                ));
            }
            Some("agent_end") if legacy_rpc => {
                // Pi 0.x checks extension shutdown requests after handling an RPC command.
                rpc_send(
                    process.stdin(),
                    json!({"type": "get_state"}),
                )
                .await?;
            }
            Some("extension_error") if commands.is_some() || benchmark_run.is_some() => {
                return Err(format!(
                    "Pi command extension: {}",
                    event["error"].as_str().unwrap_or("unknown error")
                ));
            }
            Some("message_start") if event["message"]["role"] == "assistant" => {
                outcome.start_message();
                first_thinking_delta = true;
                tool_stream.clear();
                publish_tools(&tool_stream);
            }
            Some("message_update") => {
                let update = &event["assistantMessageEvent"];
                if tool_stream.update(update, &event["message"]) {
                    publish_tools(&tool_stream);
                }
                if let Some(delta) = update["delta"].as_str() {
                    match update["type"].as_str() {
                        Some("thinking_delta") if !delta.is_empty() => {
                            if let Some(task) = &task {
                                task.trace.app().task.send_if_modified(|snapshot| {
                                    snapshot.append_chat_thinking(
                                        task.delegation,
                                        delta,
                                        first_thinking_delta,
                                    )
                                });
                            }
                            first_thinking_delta = false;
                            log(Kind::Thinking, "Pi", delta, None);
                        }
                        Some("text_delta") => {
                            outcome.text_delta(delta);
                        }
                        _ => {}
                    }
                }
            }
            Some("tool_execution_start") => {
                tool_stream.execution_start(&event);
                publish_tools(&tool_stream);
                let name = event["toolName"].as_str().unwrap_or("tool");
                outcome.tool_started(&event, work_mode || benchmark_run.is_some());
                if commands.is_some() && name == "run_command" {
                    continue;
                }
                let path = event["args"]["path"].as_str().unwrap_or_default();
                log(Kind::Tool, name, path, Some("running"));
            }
            Some("tool_execution_end") => {
                let status = outcome.tool_finished(&event, benchmark_run.is_some());
                let timing = tool_stream.execution_end(&event);
                publish_tools(&tool_stream);
                let detail = timing.as_ref().map(|timing| serde_json::to_string(timing).unwrap_or_default()).unwrap_or_default();
                if let Some(timing) = timing {
                    outcome.tool_timing(timing);
                }
                let name = event["toolName"].as_str().unwrap_or("tool");
                if commands.is_some() && name == "run_command" {
                    log(Kind::Pi, "Tool timing", &detail, None);
                    continue;
                }
                log(Kind::Tool, name, &detail, Some(status));
            }
            Some("message_end") if event["message"]["role"] == "assistant" => {
                if let Some(task) = &task {
                    task.trace.app().task.send_if_modified(|snapshot| {
                        snapshot.clear_chat_thinking(task.delegation)
                    });
                }
                let message = &event["message"];
                let reason = message["stopReason"].as_str();
                if matches!(reason, Some("error" | "aborted" | "length")) {
                    tool_stream.clear();
                    publish_tools(&tool_stream);
                }
                outcome.message_end(message, &log);
            }
            _ => {}
        }
    }

    if background.is_some() {
        return Err("Проверка закончилась до получения результата фоновой команды.".into());
    }
    let status = process.wait().await?;
    // The confined process has stopped. Import only this run's validated
    // history, never give Pi a writable handle to the persistent catalog.
    if ready && let Some(run) = &prepared.protected_run {
        if run.commit_history().map_err(|error| format!("Could not persist protected Pi history: {error}"))?
            && let Some(task) = &task
        {
            task.trace.app().task.send_if_modified(|snapshot| snapshot.chat_history_changed(task.delegation));
        }
    }
    drop(prepared.inference.take());
    process.finish_io(status, ready, &mut outcome.last_error).await?;
    let mut remote_conflicts = None;
    if let Some(mut session) = remote_session.take() {
        match session.request(json!({"tool":"status"})).await {
            Ok(status) => remote_conflicts = status["unresolved_conflicts"].as_str().map(str::to_owned),
            Err(error) => {
                if outcome.last_error.is_none() { outcome.last_error = Some(format!("Remote status unavailable: {error}")); }
            }
        }
        if let Err(error) = session.close().await {
            if outcome.last_error.is_none() { outcome.last_error = Some(format!("Remote session close failed: {error}")); }
        }
    }
    let classified = outcome.classify(work_mode,
        || remote_conflicts.or_else(|| file_versions.unresolved_conflicts()), &log);
    tool_stream.clear();
    publish_tools(&tool_stream);
    let sample_ollama = prepared.engine == Provider::Ollama && (task.is_some() || benchmark_code_mode.is_some());
    Ok(outcome.finish(classified, work_mode || benchmark_run.is_some(),
        sample_ollama.then_some(prepared.backend.as_str()), benchmark_run.map(|run| run.provider), &log).await)

}

fn report_context(task: Option<&Task<'_>>, notice: ContextNotice) {
    let Some(task) = task else { return };
    if task.context_window.is_some() {
        task.trace
            .app()
            .task
            .send_if_modified(|snapshot| snapshot.delegation_context(task.delegation, notice));
    }
}

pub(super) fn is_context_overflow(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context_window_exceeded",
        "context length exceeded",
        "exceeds the context window",
        "exceeds the context length",
        "exceeds maximum context length",
        "maximum context length is",
        "context window exceeded",
        "exceeded max context length",
        "exceeds the maximum context length",
        "exceeds the available context size",
        "exceeds model's maximum context length",
        "prompt too long",
        "prompt is too long",
    ]
    .iter()
    .any(|phrase| error.contains(phrase))
}

#[cfg(test)]
mod tests {
    #[test]
    fn code_mode_skill_only_in_enabled_runs() {
        let mut prompt=String::from("base");
        super::prepare::append_code_mode_skill(&mut prompt,false);
        assert_eq!(prompt,"base");
        super::prepare::append_code_mode_skill(&mut prompt,true);
        assert!(prompt.contains("raw JavaScript"));
        assert!(prompt.contains("tools.read"));
        assert!(prompt.contains("structuredContent"));
        assert!(!prompt.contains("description: Runtime instructions"));
    }

    use super::*;

    #[tokio::test]
    async fn pi_model_configuration_has_no_output_cap() {
        let directory = tempfile::tempdir().unwrap();
        prepare::configure_pi(directory.path(), &Provider::Ollama.pi(None).unwrap(), "worker", "worker", Some(8192)).await.unwrap();
        let bytes = std::fs::read(directory.path().join("models.json")).unwrap();
        let config: Value = serde_json::from_slice(&bytes).unwrap();
        let model = &config["providers"]["ollama"]["models"][0];
        assert!(model.get("maxTokens").is_none());
        assert_eq!(model["contextWindow"], 8192);
    }

}
