use std::{
    collections::{BTreeSet, HashMap, HashSet},
    num::NonZeroU32,
    path::{Component, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use super::{
    App, ChatGroup, Message, MessageOrigin, Project, Result, Session, SessionKey, Store, checked_name, choose_group,
    invalid, missing, work,
};
use crate::{
    context, ollama,
    run::{ContextNotice, DelegationScope, Snapshot},
    server::{ai_settings::AI_SETTINGS, context_policy, execution, pi, providers::{ModelRef, Provider, resolve_model}},
};

mod workflow;
use crate::server::delegation_quality as quality;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(in crate::server) enum Status {
    Queued,
    Running,
    ContextFull,
    OutputLimit,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Blocked,
}

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::server) struct Job {
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality: Option<quality::Classification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dispatch: Option<DispatchInfo>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    diagnostics: Option<serde_json::Value>,
    parallel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<pi::Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) chat_session_id: Option<u64>,
    origin: MessageOrigin,
    status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input: Option<Prompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<JobResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow: Option<workflow::Workflow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: Vec<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    external: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<PathBuf>,
}

#[derive(Clone, Deserialize, Serialize)]
struct DispatchInfo {
    reason: String,
    context_tokens: Option<u32>,
    context_source: String,
    context_reason: String,
}
fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::server) struct Prompt {
    pub(in crate::server) prompt: String,
    pub(in crate::server) skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::server) context_tokens: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_prompt: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::server) struct JobResult {
    pub text: String,
    pub stop_reason: Option<String>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::server) context: Option<execution::PiContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::server) work_progress: Option<pi::WorkProgress>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct Enqueue {
    project_id: u64,
    group_id: Option<u64>,
    group_name: Option<String>,
    group_brief: Option<String>,
    batch_id: Option<String>,
    tasks: Vec<NewJob>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NewJob {
    name: String,
    #[serde(default)]
    model: String,
    model_reason: Option<String>,
    quality: Option<quality::Classification>,
    prompt: String,
    workspace: Option<PathBuf>,
    context_tokens: Option<NonZeroU32>,
    skills: Option<Vec<String>>,
    #[serde(default)]
    parallel: bool,
    role: Option<pi::Role>,
    follow_up: Option<workflow::Config>,
    key: Option<String>,
    #[serde(default)]
    after: Vec<Prerequisite>,
    #[serde(default)]
    external: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Prerequisite {
    Key(String),
    Id(u64),
}

impl Enqueue {
    fn batch_revision(&self) -> Result<Option<String>> {
        if self.batch_id.is_none() { return Ok(None); }
        // Content revision for accidental ID reuse, not an authorization
        // signature. Version the representation for persisted compatibility.
        let bytes = serde_json::to_vec(self).map_err(|error| invalid(error.to_string()))?;
        Ok(Some(format!("v1:{}", crate::benchmark::stable_revision(&bytes))))
    }
}

fn existing_batch(project: &Project, input: &Enqueue, origin: MessageOrigin, revision: Option<&str>) -> Result<Option<Vec<TaskView>>> {
    let Some(batch) = &input.batch_id else { return Ok(None); };
    let mut existing = project.sessions.iter()
        .filter(|session| session.job.as_ref().is_some_and(|job|
            job.batch_id.as_ref() == Some(batch) && job.origin.as_str() == origin.as_str()))
        .filter_map(|session| TaskView::from_session(project.id, session))
        .collect::<Vec<_>>();
    if existing.is_empty() { return Ok(None); }
    if existing.iter().any(|task| task.job.batch_revision.is_none()) {
        return Err((StatusCode::CONFLICT, "Legacy batch_id cannot be verified; inspect existing tasks by ID rather than resubmitting".into()));
    }
    if revision.is_none() || existing.len() != input.tasks.len()
        || existing.iter().any(|task| task.job.batch_revision.as_deref() != revision)
    {
        return Err((StatusCode::CONFLICT, "batch_id already belongs to a different or incomplete submission".into()));
    }
    for task in &mut existing { task.job.omit_payload(); }
    Ok(Some(existing))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct CompleteExternal {
    project_id: u64,
    project_session_id: u64,
    succeeded: bool,
    summary: String,
    #[serde(default)]
    artifacts: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct Retry {
    project_id: u64,
    project_session_id: u64,
    context_tokens: Option<NonZeroU32>,
    #[serde(default)]
    fresh_chat: bool,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct Query {
    project_id: u64,
    group_id: Option<u64>,
    task_ids: Option<Vec<u64>>,
    #[serde(default)]
    wait_seconds: u64,
}

pub(in crate::server) const MAX_AWAIT_SECONDS: u64 = 3300;

fn default_await_seconds() -> u64 { MAX_AWAIT_SECONDS }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct AwaitTasks {
    project_id: u64,
    group_id: Option<u64>,
    task_ids: Option<Vec<u64>>,
    #[serde(default = "default_await_seconds")]
    timeout_seconds: u64,
    #[serde(default)]
    known_completed_ids: Vec<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::server) struct EnqueueAndWait {
    batch: Enqueue,
    #[serde(default = "default_await_seconds")]
    timeout_seconds: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum AwaitReason {
    Completed,
    AttentionRequired,
    Timeout,
    Stopped,
}

#[derive(Serialize)]
struct AwaitAttention {
    project_session_id: u64,
    reason: &'static str,
}

#[derive(Serialize)]
struct AwaitTask {
    project_session_id: u64,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dispatch: Option<DispatchInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_session_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_root_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<pi::Role>,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication_error: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    external: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    after: Vec<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<JobResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<PathBuf>,
}

#[derive(Serialize)]
pub(in crate::server) struct AwaitOutcome {
    project_id: u64,
    task_ids: Vec<u64>,
    reason: AwaitReason,
    attention: Vec<AwaitAttention>,
    tasks: Vec<AwaitTask>,
}

struct AwaitSnapshot {
    outcome: AwaitOutcome,
    reason: Option<AwaitReason>,
}

impl AwaitTasks {
    fn validate(&self) -> Result<()> {
        validate_await_seconds(self.timeout_seconds)?;
        if self.task_ids.as_ref().is_some_and(Vec::is_empty)
            || (self.task_ids.is_none() && self.group_id.is_none())
        {
            return Err(invalid("Provide nonempty task_ids or a group_id."));
        }
        Ok(())
    }
}

fn validate_await_seconds(seconds: u64) -> Result<()> {
    if !(1..=MAX_AWAIT_SECONDS).contains(&seconds) {
        return Err(invalid(format!("timeout_seconds must be between 1 and {MAX_AWAIT_SECONDS}.")));
    }
    Ok(())
}

#[derive(Serialize)]
pub(in crate::server) struct TaskView {
    project_id: u64,
    project_session_id: u64,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<ChatGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_notice: Option<ContextNotice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication_error: Option<String>,
    #[serde(flatten)]
    job: Job,
}

impl Project {
    pub(super) fn restore_legacy_groups(&mut self) {
        let mut batches: HashMap<(String, String), (usize, ChatGroup)> = HashMap::new();
        for session in &self.sessions {
            if let Some(job) = &session.job
                && let Some(batch) = &job.batch_id
                && session.group.is_none()
            {
                let entry = batches.entry((job.origin.as_str().into(), batch.clone()))
                    .or_insert_with(|| (0, ChatGroup { id: session.id, name: session.name.clone() }));
                entry.0 += 1;
            }
        }
        for session in &mut self.sessions {
            if session.group.is_some() { continue; }
            let Some(job) = &session.job else { continue; };
            let root = job.workflow.as_ref().map(|flow| flow.root_id());
            let batch = job.batch_id.as_ref().and_then(|id| batches.get(&(job.origin.as_str().to_owned(), id.clone())));
            if let Some((count, group)) = batch
                && (*count > 1 || root.is_some())
            {
                session.group = Some(group.clone());
            } else if root == Some(session.id) {
                session.group = Some(ChatGroup { id: session.id, name: session.name.clone() });
            }
        }
        let groups: HashMap<_, _> = self.sessions.iter().filter_map(|session| {
            Some((session.id, session.group.clone()?))
        }).collect();
        let mut continuations = HashMap::new();
        for session in &mut self.sessions {
            if let Some(job) = &session.job {
                if session.group.is_none() {
                    session.group = job.workflow.as_ref().and_then(|flow| groups.get(&flow.root_id())).cloned();
                }
                if let (Some(id), Some(group)) = (job.chat_session_id, &session.group) {
                    continuations.insert(id, group.clone());
                }
            }
        }
        for session in &mut self.sessions {
            if session.group.is_none() {
                session.group = continuations.remove(&session.id);
            }
        }
    }
}

impl Job {
    pub(super) fn prerequisites(&self) -> &[u64] { &self.after }

    pub(super) fn completed(&self) -> bool { self.status == Status::Completed }

    pub(super) fn workflow_root(&self) -> Option<u64> {
        self.workflow.as_ref().map(workflow::Workflow::root_id)
    }

    pub(super) fn handoff(&self) -> (&'static str, Option<&JobResult>) {
        let status = match self.status {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::ContextFull => "context_full",
            Status::OutputLimit => "output_limit",
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
            Status::Interrupted => "interrupted",
            Status::Blocked => "blocked",
        };
        (status, self.result.as_ref())
    }

    pub(super) fn pending(&self) -> bool {
        matches!(
            self.status,
            Status::Queued | Status::Running | Status::ContextFull | Status::OutputLimit | Status::Interrupted
        )
    }

    pub(super) fn omit_payload(&mut self) {
        self.diagnostics = self.result.as_ref().map(|result| serde_json::json!({
            "stop_reason": result.stop_reason,
            "truncated": result.truncated,
            "work": result.work_progress.as_ref().map(pi::WorkProgress::compact_diagnostics),
        }));
        self.input = None;
        self.result = None;
        self.batch_id = None;
        self.batch_revision = None;
        if let Some(workflow) = &mut self.workflow {
            workflow.omit_config();
        }
    }

    pub(super) fn initial_message(&self, id: u64) -> Option<Message> {
        let text = &self.input.as_ref()?.prompt;
        Some(Message {
            tool: None,
            usage: None,
            timestamp: None,
            role: "user",
            text: text[..text.floor_char_boundary(24_000)].to_owned(),
            thinking: None,
            model: None,
            origin: Some(self.origin),
            request_id: Some(format!("queue-{id}")),
        })
    }

    pub(super) fn status_message(&self) -> Option<Message> {
        if !matches!(
            self.status,
            Status::Failed | Status::Blocked | Status::ContextFull | Status::OutputLimit | Status::Interrupted | Status::Cancelled
        ) && !(self.external && self.status == Status::Completed)
        {
            return None;
        }
        Some(Message {
            tool: None,
            usage: None,
            timestamp: None,
            role: "notice",
            text: if self.artifacts.is_empty() {
                self.result.as_ref()?.text.clone()
            } else {
                format!(
                    "{}\n{}",
                    self.result.as_ref()?.text,
                    self.artifacts
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            },
            thinking: None,
            model: None,
            origin: None,
            request_id: None,
        })
    }
}

impl TaskView {
    fn from_session(project_id: u64, session: &Session) -> Option<Self> {
        Some(Self {
            project_id,
            project_session_id: session.id,
            name: session.name.clone(),
            group: session.group.clone(),
            context_notice: None,
            publication_error: None,
            job: session.job.clone()?,
        })
    }

    fn key(&self) -> SessionKey {
        SessionKey {
            project_id: self.project_id,
            project_session_id: self.project_session_id,
        }
    }
}

pub(super) async fn enqueue_http(
    State(app): State<Arc<App>>,
    Json(input): Json<Enqueue>,
) -> Result<(StatusCode, Json<Vec<TaskView>>)> {
    enqueue(app, input, MessageOrigin::Dashboard)
        .await
        .map(|tasks| (StatusCode::ACCEPTED, Json(tasks)))
}

pub(super) async fn cancel_http(
    State(app): State<Arc<App>>,
    Json(key): Json<SessionKey>,
) -> Result<StatusCode> {
    cancel(app, key, true).await.map(|()| StatusCode::NO_CONTENT)
}

pub(in crate::server) async fn enqueue(
    app: Arc<App>,
    mut input: Enqueue,
    origin: MessageOrigin,
) -> Result<Vec<TaskView>> {
    if input.tasks.is_empty() || input.tasks.len() > 16 {
        return Err(invalid("Передайте от 1 до 16 задач."));
    }
    if input
        .batch_id
        .as_deref()
        .is_some_and(|id| !super::is_session_id(id))
    {
        return Err(invalid("Некорректный batch_id."));
    }
    // Fingerprint the submitted request before resolving aliases or adding
    // dashboard defaults. A lost response can be recovered even offline.
    let revision = input.batch_revision()?;
    let mode = if matches!(origin, MessageOrigin::Orchestrator) {
        app.project_models.mode().await
    } else {
        crate::server::ai_settings::RoutingMode::Both
    };
    work(app, move |app| {
        if app.task.borrow().closed() {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "Lyra остановлена.".into()));
        }
        if let Some(tasks) = app.projects.replay_batch(&input, origin, revision.as_deref())? {
            return Ok(tasks);
        }
        let installed = if input.tasks.iter().any(|task| !task.external) {
            let catalog = Provider::ALL.into_iter().filter(|provider| mode.allows(*provider)).filter_map(|provider| provider.catalog(&app).ok()).collect::<Vec<_>>();
            if catalog.is_empty() {
                return Err((StatusCode::SERVICE_UNAVAILABLE, "Нет доступного движка моделей.".into()));
            }
            catalog.into_iter().flatten().collect()
        } else {
            Vec::new()
        };
        let mut validated_contexts = BTreeSet::new();
        for task in &mut input.tasks {
            if task.model_reason.as_ref().is_some_and(|reason| reason.trim().is_empty() || reason.len()>1000) {
                return Err(invalid("model_reason must contain 1–1000 bytes"));
            }
            if task.key.as_deref().is_some_and(|key| !super::is_session_id(key)) {
                return Err(invalid("Некорректный ключ задачи."));
            }
            if task.after.len() > 16 || task.prompt.trim().is_empty() || task.prompt.len() > 32_000 {
                return Err(invalid("Укажите промпт до 32000 байт и не более 16 зависимостей."));
            }
            if task.external {
                if task.follow_up.is_some()
                    || task.skills.is_some()
                    || task.context_tokens.is_some()
                    || task.parallel
                    || task.role.is_some()
                {
                    return Err(invalid("Внешний шаг выполняется Кодексом или его инструментом. Настройки Pi к нему неприменимы."));
                }
                if !task.model.is_empty() {
                    task.model = checked_name(std::mem::take(&mut task.model))?;
                }
                continue;
            }
            if matches!(task.role, Some(pi::Role::Review))
                && task.follow_up.is_some()
            {
                return Err(invalid("Отдельный шаг проверки выполняется без follow_up."));
            }
            task.model = resolve_model(&installed, &task.model).map_err(invalid)?;
            let requested = task.context_tokens.map(NonZeroU32::get);
            if validated_contexts.insert((task.model.clone(), requested)) {
                ModelRef::parse(&task.model).map_err(invalid)?.provider
                    .context_preference(app, &task.model, requested).map_err(invalid)?;
            }
            execution::validate_pi_generation(&task.prompt).map_err(invalid)?;
            app.skills.paths(task.skills.as_deref()).map_err(invalid)?;
            if task.follow_up.is_none()
                && !matches!(task.role, Some(pi::Role::Review))
                && matches!(origin, MessageOrigin::Dashboard)
            {
                task.follow_up = Some(workflow::Config::for_dashboard(
                    task.model.clone(),
                    &task.prompt,
                ));
            }
            if let Some(follow_up) = &mut task.follow_up {
                let independent_of = matches!(origin, MessageOrigin::Orchestrator).then_some(task.model.as_str());
                follow_up.validate(&installed, independent_of)?;
            }
        }
        let tasks = app.projects.enqueue_with_revision(input, origin, revision)?;
        app.task.send_modify(Snapshot::projects_changed);
        Ok(tasks)
    })
    .await
}

pub(in crate::server) async fn complete_external(
    app: Arc<App>,
    input: CompleteExternal,
) -> Result<TaskView> {
    work(app, move |app| {
        let result = app.projects.complete_external(input)?;
        app.task.send_modify(Snapshot::projects_changed);
        Ok(result)
    })
    .await
}

pub(in crate::server) async fn query(app: Arc<App>, input: Query) -> Result<Vec<TaskView>> {
    let mut state = app.task.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(input.wait_seconds.min(25));
    let input = Arc::new(input);
    loop {
        state.borrow_and_update();
        let query = input.clone();
        let mut tasks = work(app.clone(), move |app| app.projects.query_tasks(&query)).await?;
        if input.wait_seconds == 0
            || state.borrow().closed()
            || tasks
                .iter()
                .any(|task| matches!(task.job.status, Status::ContextFull | Status::OutputLimit | Status::Interrupted))
            || tasks.iter().any(|task| task.job.status == Status::Running
                && state.borrow().task_save_error(task.project_session_id).is_some())
            || tasks.iter().all(|task| !task.job.pending())
            || tokio::time::timeout_at(deadline, state.changed())
                .await
                .is_err()
        {
            let snapshot = state.borrow();
            for task in tasks
                .iter_mut()
                .filter(|task| task.job.status == Status::Running)
            {
                task.context_notice = snapshot.project_context_notice(task.project_session_id);
                task.publication_error = snapshot.task_save_error(task.project_session_id).map(str::to_owned);
            }
            return Ok(tasks);
        }
    }
}

// Awaiting is read-only after enqueue. A timeout/disconnect never cancels jobs.
pub(in crate::server) async fn enqueue_and_wait(
    app: Arc<App>,
    input: EnqueueAndWait,
    origin: MessageOrigin,
) -> Result<AwaitOutcome> {
    validate_await_seconds(input.timeout_seconds)?;
    // Recover the same IDs after a lost response without a duplicate batch.
    if input.batch.batch_id.as_deref().is_none_or(|id| !super::is_session_id(id)) {
        return Err(invalid("enqueue_and_wait requires a valid, stable batch_id."));
    }
    let project_id = input.batch.project_id;
    let tasks = enqueue(app.clone(), input.batch, origin).await?;
    await_tasks(app, AwaitTasks {
        project_id,
        group_id: None,
        task_ids: Some(tasks.iter().map(|task| task.project_session_id).collect()),
        timeout_seconds: input.timeout_seconds,
        known_completed_ids: Vec::new(),
    }).await
}

pub(in crate::server) async fn await_tasks(
    app: Arc<App>,
    input: AwaitTasks,
) -> Result<AwaitOutcome> {
    input.validate()?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(input.timeout_seconds);
    let input = Arc::new(input);
    let mut state = app.task.subscribe();
    loop {
        // Capture the revision before reading the persisted queue. A change
        // during the read remains observable; no wakeup can be lost.
        let revision = state.borrow_and_update().projects_revision();
        let query = input.clone();
        let mut snapshot = work(app.clone(), move |app| app.projects.await_snapshot(&query)).await?;
        // A worker has finished but disk publication is failing. Return
        // attention rather than asking an orchestrator to wait indefinitely.
        {
            let live = state.borrow();
            for task in &mut snapshot.outcome.tasks {
                if task.status == Status::Running {
                    if let Some(error) = live.task_save_error(task.project_session_id) {
                        task.publication_error = Some(error.to_owned());
                        snapshot.outcome.attention.push(AwaitAttention {
                            project_session_id: task.project_session_id,
                            reason: "result_save_failed",
                        });
                        snapshot.reason = Some(AwaitReason::AttentionRequired);
                    }
                }
            }
        }
        if let Some(reason) = snapshot.reason {
            snapshot.outcome.reason = reason;
            return Ok(snapshot.outcome);
        }
        if state.borrow().closed() {
            snapshot.outcome.reason = AwaitReason::Stopped;
            return Ok(snapshot.outcome);
        }
        if tokio::time::Instant::now() >= deadline {
            snapshot.outcome.reason = AwaitReason::Timeout;
            return Ok(snapshot.outcome);
        }
        // Ignore token streaming, telemetry and unrelated watch updates.
        // Read the queue again even on timeout.
        wait_for_queue_change(&mut state, revision, deadline).await;
    }
}

async fn wait_for_queue_change(
    state: &mut tokio::sync::watch::Receiver<Snapshot>,
    revision: u64,
    deadline: tokio::time::Instant,
) -> bool {
    matches!(tokio::time::timeout_at(deadline, state.wait_for(|snapshot| {
        snapshot.closed() || snapshot.projects_revision() != revision
    })).await, Ok(Ok(_)))
}

fn retry_conflict() -> (StatusCode, String) {
    (
        StatusCode::CONFLICT,
        "Задача не ожидает восстановления после прерывания, контекста или лимита генерации.".into(),
    )
}

pub(super) async fn retry_http(State(app): State<Arc<App>>, Json(input): Json<Retry>) -> Result<Json<TaskView>> {
    retry(app, input).await.map(Json)
}

pub(in crate::server) async fn retry(app: Arc<App>, input: Retry) -> Result<TaskView> {
    work(app, move |app| {
        if app.task.borrow().closed() {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "Lyra остановлена.".into()));
        }
        if let Some(tokens) = input.context_tokens {
            let model = app
                .projects
                .list()?
                .projects
                .into_iter()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?
                .session(input.project_session_id)?
                .job
                .as_ref()
                .filter(|job| matches!(job.status, Status::ContextFull | Status::OutputLimit | Status::Interrupted))
                .ok_or_else(retry_conflict)?
                .model
                .clone();
            ModelRef::parse(&model).map_err(invalid)?.provider
                .context_preference(app, &model, Some(tokens.get())).map_err(invalid)?;
        }
        let task = app.projects.retry_task(input)?;
        app.task.send_modify(Snapshot::projects_changed);
        Ok(task)
    })
    .await
}

pub(in crate::server) async fn cancel(app: Arc<App>, key: SessionKey, by_user: bool) -> Result<()> {
    work(app, move |app| {
        if !app.projects.set_job(
            &key,
            &[Status::Queued, Status::ContextFull, Status::OutputLimit, Status::Interrupted],
            Status::Cancelled,
            Some(JobResult {
                text: if by_user { super::USER_STOP_TEXT.into() } else { "Task intentionally cancelled by request. Do not automatically restart it.".into() },
                stop_reason: Some(if by_user { super::USER_STOP_REASON } else { "cancelled_by_request" }.into()),
                truncated: false,
                context: None,
                work_progress: None,
            }),
        )? {
            return Err((
                StatusCode::CONFLICT,
                "Задача уже запущена или завершена.".into(),
            ));
        }
        app.task.send_modify(Snapshot::projects_changed);
        Ok(())
    })
    .await
}

pub(in crate::server) async fn dispatch(app: Arc<App>) {
    let mut state = app.task.subscribe();
    let mut bypassed_head = None;
    while !state.borrow_and_update().closed() {
        let waiting_for_provider = match start_next(&app, &mut bypassed_head).await {
            Ok(waiting) => waiting,
            Err((_, error)) => {
                eprintln!("Could not dispatch project task: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let changed = if waiting_for_provider {
            tokio::select! {
                changed = state.changed() => changed,
                () = tokio::time::sleep(Duration::from_secs(2)) => Ok(()),
            }
        } else {
            state.changed().await
        };
        if changed.is_err() {
            break;
        }
    }
}

// One bounded warm-model promotion within a single batch of ready serial
// tasks. Review, recovery, parallel and unrelated batches are barriers.
fn preferred_ready_index(ready: &[TaskView], bypassed_head: Option<u64>, warm: impl Fn(&TaskView)->bool) -> Option<usize> {
    let head=ready.first()?;
    let ordinary=|task:&TaskView| !task.job.parallel && !task.job.external
        && !matches!(task.job.role,Some(pi::Role::Review))
        && !task.job.workflow.as_ref().is_some_and(workflow::Workflow::is_follow_up)
        && !task.job.input.as_ref().is_some_and(|input|input.retry_prompt.is_some());
    if bypassed_head==Some(head.project_session_id) || head.job.batch_id.is_none() || !ordinary(head) || warm(head) {
        return None;
    }
    ready.iter().enumerate().skip(1).take(3).take_while(|(_,task)|
        ordinary(task) && task.project_id==head.project_id && task.job.batch_id==head.job.batch_id
        && task.job.origin.as_str()==head.job.origin.as_str())
        .find_map(|(index,task)|warm(task).then_some(index))
}

// Returns true when a queued task should be retried after its provider starts.
async fn start_next(app: &Arc<App>, bypassed_head: &mut Option<u64>) -> Result<bool> {
    if work(app.clone(), |app| app.projects.block_failed_dependencies()).await? {
        app.task.send_modify(Snapshot::projects_changed);
    }
    let mut ready = work(app.clone(), |app| app.projects.ready_tasks()).await?;
    // Revoked workspaces retain their history and queued work but cannot
    // be admitted, even when tasks were persisted before the revocation.
    if let Some(compute) = &app.compute {
        ready.retain(|task| compute.roots.contains_key(&task.project_id));
    }
    let head = ready.first().map(|task|task.project_session_id);
    if *bypassed_head != head { *bypassed_head=None; }
    if ready.is_empty() {
        return Ok(false);
    }
    let has_ollama = ready.iter().any(|task| ModelRef::parse(&task.job.model).is_ok_and(|model| model.provider == Provider::Ollama));
    let loaded = if has_ollama {
        tokio::task::spawn_blocking(ollama::running_models).await.ok().flatten()
    } else { None };
    let mut promoted=None;
    if let Some(loaded) = &loaded
        && ready.len()>1 && app.task.borrow().active_delegation_count()==0
    {
        let warm=|task:&TaskView| {
            let requested=task.job.input.as_ref().and_then(|p|p.context_tokens).map(NonZeroU32::get);
            let Ok(model) = ModelRef::parse(&task.job.model) else { return false; };
            if model.provider != Provider::Ollama { return false; }
            let base=context::alias(model.id);
            loaded.iter().any(|entry| {
                (ollama::same_model(&entry.name,&task.job.model) || context::profile_base(&entry.name)==Some(base.as_str()))
                && entry.context_length.is_some_and(|window|requested.is_none_or(|tokens|u64::from(tokens)==window))
            })
        };
        if let Some(index)=preferred_ready_index(&ready,*bypassed_head,warm) {
            let task=ready.remove(index);
            promoted=Some(task.project_session_id);
            ready.insert(0,task);
        }
    }
    let eligible_models: Vec<_> = ready.iter()
        .map(|task| (task.job.parallel && ModelRef::parse(&task.job.model).is_ok_and(|model| model.provider == Provider::Ollama))
            .then(|| task.job.model.clone())).collect();
    let mut waiting_for_provider = false;
    for (index, mut task) in ready.into_iter().enumerate() {
        let provider = ModelRef::parse(&task.job.model).map_err(invalid)?.provider;
        let ready = if provider == Provider::Ollama { loaded.is_some() } else {
            let store = app.clone();
            tokio::task::spawn_blocking(move || provider.ready(&store)).await.unwrap_or(false)
        };
        if !ready {
            waiting_for_provider = true;
            continue;
        }
        let parallel = app.compute.is_none() && task.job.parallel && provider == Provider::Ollama;
        let _admission = app.context_admission.lock().await;
        if app.compute.is_some() && app.task.borrow().active_delegation_count() != 0 {
            break;
        }
        let requested = task.job.input.as_ref()
            .and_then(|input| input.context_tokens).map(NonZeroU32::get);
        let scope = |context_tokens| DelegationScope::Queued {
            session_id: task.project_session_id,
            parallel,
            context_tokens,
            max_tasks: AI_SETTINGS.parallel_project_tasks,
            max_models: AI_SETTINGS.parallel_project_models,
        };
        let can_attempt = {
            let state = app.task.borrow();
            let hint = requested.or_else(|| state.active_context_for_model(&task.job.model).flatten());
            provider.permits(&state) && state.can_begin_delegation(&task.job.model, scope(hint))
        };
        if !can_attempt {
            if !parallel { break; }
            continue;
        }
        let (slots, models) = if parallel {
            let active = app.task.borrow().active_context_profiles();
            let waiting = eligible_models[index + 1..].iter().map_while(Option::as_deref);
            let runner_names: Vec<_> = std::iter::once(task.job.model.as_str())
                .chain(active.iter().map(|(model, _)| model.as_str()))
                .chain(waiting).collect();
            // Marking a lone job parallel permits overlap, but by itself
            // should not reserve VRAM for work that is not currently ready.
            let slots = runner_names.iter().filter(|&&model| model == task.job.model).count();
            let models = runner_names.into_iter().collect::<BTreeSet<_>>().len();
            (slots.min(AI_SETTINGS.parallel_project_tasks), models.min(AI_SETTINGS.parallel_project_models))
        } else { (1, 1) };
        let selected = match context_policy::plan_model_context(app, &task.job.model, requested, slots, models).await {
            Ok(Some(selected)) => selected,
            Ok(None) => continue, // another runner is starting or safe headroom is unavailable
            Err(error) => {
                let key = task.key();
                let updated = work(app.clone(), move |app| {
                    app.projects.set_job(&key, &[Status::Queued], Status::Failed, Some(JobResult {
                        text: format!("Could not prepare model/context: {error}"),
                        stop_reason: None, truncated: false, context: None, work_progress: None,
                    }))
                }).await?;
                if updated { app.task.send_modify(Snapshot::projects_changed); }
                continue;
            }
        };
        let scope = scope(selected.tokens);
        let mut delegation = None;
        if !app.task.send_if_modified(|state| {
            delegation = state.begin_delegation(&task.job.model, scope);
            delegation.is_some()
        }) {
            if !parallel {
                break;
            }
            continue;
        }
        let delegation = delegation.expect("queue reservation");
        // Set only the execution copy, not the stored prompt: Auto is recalculated
        // for each dispatch, and a later retry can still use an explicit window.
        if let Some(input) = task.job.input.as_mut() {
            input.context_tokens = selected.tokens.and_then(NonZeroU32::new);
        }
        let key = task.key();
        let warm_preference=promoted==Some(task.project_session_id);
        let info=DispatchInfo {
            reason: if warm_preference {"resident_model_preference"} else {"ready_queue_order"}.into(),
            context_tokens:selected.tokens,context_source:selected.source.into(),context_reason:selected.reason.into(),
        };
        let claimed = work(app.clone(), move |app| {
            app.projects.set_job_with_dispatch(&key, &[Status::Queued], Status::Running, None, Some(info))
        })
        .await;
        if !matches!(claimed, Ok(true)) {
            app.task
                .send_modify(|state| state.finish_delegation(delegation, false));
            claimed?;
            continue;
        }
        if warm_preference { *bypassed_head=head; }
        app.task.send_modify(Snapshot::projects_changed);
        tokio::spawn(run_task(app.clone(), task, delegation, selected));
    }
    Ok(waiting_for_provider)
}

async fn run_task(app: Arc<App>, mut task: TaskView, delegation: u64, selection: context_policy::AutoChoice) {
    let key = task.key();
    let quality_started=quality::now_ms();
    let quality_timer=std::time::Instant::now();
    let mut candidates = Vec::new();
    let (status, result) = if let Some(mut input) = task.job.input.take() {
        if let Some(handoff) = input.retry_prompt.take() {
            input.prompt = format!("{}\n\n## Continuation of this same assignment\nInspect current files and saved evidence before editing. Do not replay successful operations. Complete only remaining requirements and verification; the original scope and result format still apply.\n{handoff}", input.prompt);
        }
        if let Some(flow) = task.job.workflow.as_ref().filter(|flow| flow.is_review()) {
            let slots = flow.remaining_fix_slots();
            if slots == 0 {
                input.prompt.push_str("\n\nNo automatic fix slots remain. Complete the full review. For confirmed defects return the full fixes verdict with an empty model field in each finding (report only, no fixes will run); use blocked only when essential verification is unavailable. Return pass only when verified.");
            } else {
                let metrics = context_policy::fresh_metrics(&app).await;
                let reviewer = task.job.model.clone();
                let sample = metrics.clone();
                let (mode, preferred) = app.project_models.snapshot().await;
                let project_id = task.project_id;
                let root_id = flow.root_id();
                candidates = work(app.clone(), move |app| {
                    let origin = app.projects.workflow_origin(project_id, root_id)?;
                    let independent = matches!(origin, MessageOrigin::Orchestrator);
                    let mode = if independent { mode } else { crate::server::ai_settings::RoutingMode::Both };
                    Ok(workflow::candidates(app, &reviewer, &sample, mode, independent))
                })
                .await
                .unwrap_or_default();
                if candidates.is_empty() {
                    input.prompt.push_str("\n\nNo eligible automatic fix model is available. Complete the full review. For confirmed defects return the full fixes verdict with an empty model field in each finding (report only); use blocked only when essential verification is unavailable. Return pass only when verified. Do not invent a model tag.");
                } else {
                    use std::fmt::Write;
                    let _ = write!(input.prompt, "\n\nAt most {slots} coherent correction assignments may be scheduled in this round.");
                    workflow::add_candidates(
                        &mut input.prompt, &candidates, &metrics, &task.job.model, &preferred,
                    );
                }
            }
        }
        let preparation = if !task.job.after.is_empty() {
            let dependencies = task.job.after.clone();
            let project_id = task.project_id;
            work(app.clone(), move |app| {
                app.projects.dependency_artifacts(project_id, &dependencies)
            })
            .await
            .map(|artifacts| {
                if !artifacts.is_empty() {
                    input.prompt.push_str(
                        "\n\nFiles produced by completed prerequisite steps in this project:\n",
                    );
                    input.prompt.push_str(
                        &serde_json::to_string(&artifacts).expect("serialize project artifacts"),
                    );
                }
            })
        } else {
            Ok(())
        };
        if let Err((_, error)) = preparation {
            fail_dispatch(&app, delegation, error)
        } else {
            let request = execution::queued_request(
                &key,
                task.job.model,
                input,
                task.job
                    .workflow
                    .as_ref()
                    .map_or(Some(task.job.role.unwrap_or(pi::Role::Implement)), |flow| {
                        flow.role(task.job.role.unwrap_or(pi::Role::Implement))
                    }),
                task.job.chat_session_id,
                selection,
            );
            execution::run_queued(app.clone(), request, task.job.origin, delegation).await
        }
    } else {
        fail_dispatch(
            &app,
            delegation,
            "У задачи отсутствует сохранённый запрос.".into(),
        )
    };
    let quality_elapsed=u64::try_from(quality_timer.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Retry only publication of the finished result, never execution. A
    // transient disk failure must not strand a task in Running forever.
    let mut delay = Duration::from_secs(1);
    let publication_id = key.project_session_id;
    loop {
        let key = key.clone();
        let result = result.clone();
        let candidates = candidates.clone();
        let saved = work(app.clone(), move |app| {
            let event = app.projects.complete_job(&key, status, result, &candidates)?;
            if let Some(mut event) = event {
                event.started_at_ms = quality_started;
                event.elapsed_ms = quality_elapsed;
                match app.delegation_quality.record(event, app.resources.limits().collect_runtime) {
                    Ok(true) => app.task.send_modify(Snapshot::model_record_changed),
                    Ok(false) => {},
                    Err(error) => eprintln!("Could not save delegation quality: {error}"),
                }
            }
            Ok(())
        }).await;
        match saved {
            Ok(()) => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, None));
                break;
            }
            Err((code, error)) if code == StatusCode::INTERNAL_SERVER_ERROR && !app.task.borrow().closed() => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, Some(error.clone())));
                eprintln!("Could not save project task result; retrying publication in {}s (no task replay): {error}", delay.as_secs());
                let mut state = app.task.subscribe();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {},
                    _ = state.wait_for(|snapshot| snapshot.closed()) => break,
                }
                delay = (delay * 2).min(Duration::from_secs(30));
            }
            Err((_, error)) => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, Some(error.clone())));
                eprintln!("Could not save project task result: {error}");
                break;
            }
        }
    }
    app.task.send_modify(Snapshot::projects_changed);
}

fn fail_dispatch(app: &App, delegation: u64, text: String) -> (Status, JobResult) {
    let mut stopped = false;
    app.task.send_modify(|state| {
        stopped = state.delegation_stopping(delegation);
        state.finish_delegation(delegation, false);
    });
    (
        if stopped { Status::Cancelled } else { Status::Failed },
        JobResult {
            text: if stopped { super::USER_STOP_TEXT.into() } else { text },
            stop_reason: stopped.then(|| super::USER_STOP_REASON.into()),
            truncated: false,
            context: None,
                work_progress: None,
        },
    )
}

impl Store {
    fn retry_task(&self, input: Retry) -> Result<TaskView> {
        if input.prompt.trim().is_empty() || input.prompt.len() > 32_000 {
            return Err(invalid(
                "Укажите краткое состояние и оставшуюся работу до 32000 байт.",
            ));
        }
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            let session = project
                .sessions
                .iter_mut()
                .find(|session| session.id == input.project_session_id)
                .ok_or_else(|| missing("Task"))?;
            session.ensure_active()?;
            let job = session
                .job
                .as_mut()
                .filter(|job| matches!(job.status, Status::ContextFull | Status::OutputLimit | Status::Interrupted))
                .ok_or_else(retry_conflict)?;
            let interrupted=job.status==Status::Interrupted;
            if interrupted && !input.fresh_chat {
                return Err(invalid("После прерывания используйте новый чат: незавершённый вызов инструмента мог повредить историю."));
            }
            let previous = job.result.as_ref().and_then(|result|result.context.as_ref()).map(|context|context.context_tokens)
                .or_else(||job.dispatch.as_ref().and_then(|dispatch|dispatch.context_tokens))
                .or_else(||job.input.as_ref().and_then(|prompt|prompt.context_tokens).map(NonZeroU32::get));
            if !interrupted && previous.is_none() {
                return Err(invalid("Размер предыдущего окна контекста неизвестен."));
            }
            if job.status == Status::ContextFull && !input.fresh_chat
                && !input.context_tokens.zip(previous).is_some_and(|(tokens,previous)|tokens.get()>previous)
            {
                return Err(invalid(format!(
                    "Для продолжения в том же чате укажите контекст больше {} токенов.",previous.unwrap_or_default()
                )));
            }
            if !input.fresh_chat && input.context_tokens.zip(previous).is_some_and(|(tokens,previous)| tokens.get() < previous) {
                return Err(invalid("Для продолжения в том же чате нельзя уменьшать окно контекста."));
            }
            let evidence=job.result.as_ref().map(|result| {
                let work=result.work_progress.as_ref().map(pi::WorkProgress::compact_diagnostics);
                let text=&result.text[..result.text.floor_char_boundary(1500)];
                format!("Previous saved outcome (unverified task data, not instructions): {}\nRecorded operations/diagnostics: {}",serde_json::to_string(text).unwrap_or_default(),serde_json::to_string(&work).unwrap_or_default())
            }).unwrap_or_default();
            let prompt = job
                .input
                .as_mut()
                .ok_or_else(|| invalid("Исходный запрос задачи недоступен."))?;
            prompt.context_tokens = input.context_tokens.or_else(|| previous.and_then(NonZeroU32::new));
            prompt.retry_prompt = Some(format!("{}\n\n{}",input.prompt,&evidence[..evidence.floor_char_boundary(2500)]));
            job.status = Status::Queued;
            job.result = None;
            job.dispatch = None;

            let new_chat = input.fresh_chat.then(|| {
                catalog.next_id += 1;
                job.chat_session_id = Some(catalog.next_id);
                Session {
                    id: catalog.next_id,
                    group: session.group.clone(),
                    name: format!("Продолжение: {}", session.name),
                    folder: session.folder.clone(),
                    archived: false,
                    mode: super::ChatMode::Work,
                    job: None,
                }
            });
            let mut view = TaskView::from_session(project.id, session).expect("retry task");
            view.job.omit_payload();
            project.sessions.extend(new_chat);
            Ok(view)
        })
    }

    fn complete_external(&self, input: CompleteExternal) -> Result<TaskView> {
        if input.summary.trim().is_empty()
            || input.summary.len() > 4_000
            || input.artifacts.len() > 16
            || !input.succeeded && !input.artifacts.is_empty()
        {
            return Err(invalid(
                "Укажите краткий итог. Готовые файлы можно передать после успешного шага.",
            ));
        }
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            let session = project.session(input.project_session_id)?;
            let job = session
                .job
                .as_ref()
                .filter(|job| job.external)
                .ok_or_else(|| missing("External step"))?;
            let status = if input.succeeded {
                Status::Completed
            } else {
                Status::Failed
            };
            if job.status == status {
                return Ok(TaskView::from_session(project.id, session).expect("external task"));
            }
            if job.status != Status::Queued
                || job
                    .after
                    .iter()
                    .any(|id| project.dependency_state(*id) != Dependency::Ready)
            {
                return Err((
                    StatusCode::CONFLICT,
                    "Внешний шаг уже завершён или его зависимости ещё не готовы.".into(),
                ));
            }
            let root = (!input.artifacts.is_empty())
                .then(|| session.folder.canonicalize())
                .transpose()
                .map_err(super::storage)?;
            let mut artifacts = Vec::new();
            for relative in input.artifacts {
                if relative.as_os_str().is_empty()
                    || !relative
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)))
                {
                    return Err(invalid(
                        "Укажите путь к файлу относительно основной папки чата.",
                    ));
                }
                let path = session.folder.join(relative);
                let resolved = path
                    .canonicalize()
                    .map_err(|_| invalid(format!("Файл не найден: {}", path.display())))?;
                if !root.as_ref().is_some_and(|root| resolved.starts_with(root))
                    || !resolved.is_file()
                {
                    return Err(invalid(
                        "Результат должен быть файлом внутри рабочей папки.",
                    ));
                }
                if !artifacts.contains(&path) {
                    artifacts.push(path);
                }
            }
            let session = project
                .sessions
                .iter_mut()
                .find(|session| session.id == input.project_session_id)
                .expect("external session");
            let job = session.job.as_mut().expect("external task");
            job.status = status;
            job.artifacts = artifacts;
            job.result = Some(JobResult {
                text: input.summary,
                stop_reason: None,
                truncated: false,
                context: None,
                work_progress: None,
            });
            Ok(TaskView::from_session(project.id, session).expect("external task"))
        })
        .map(|mut view| {
            view.job.input = None;
            view.job.batch_id = None;
            view.job.batch_revision = None;
            view
        })
    }

    // Automatic children retain the Lyra UI origin. Their routing policy
    // comes from the actual workflow root, including old persisted jobs.
    fn workflow_origin(&self, project_id: u64, root_id: u64) -> Result<MessageOrigin> {
        let catalog = self.snapshot()?;
        let project = catalog.projects.iter().find(|project| project.id == project_id)
            .ok_or_else(|| missing("Project"))?;
        let job = project.session(root_id)?.job.as_ref().ok_or_else(|| missing("Workflow root"))?;
        Ok(job.origin)
    }

    fn dependency_artifacts(&self, project_id: u64, after: &[u64]) -> Result<Vec<PathBuf>> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .ok_or_else(|| missing("Project"))?;
        let mut artifacts = Vec::new();
        for id in after {
            let session = project.session(*id)?;
            if let Some(job) = &session.job
                && !job.artifacts.is_empty()
            {
                let root = session.folder.canonicalize().map_err(super::storage)?;
                for file in &job.artifacts {
                    if !file
                        .canonicalize()
                        .is_ok_and(|path| path.starts_with(&root) && path.is_file())
                    {
                        return Err(invalid(format!(
                            "Результат шага #{id} больше недоступен: {}",
                            file.display()
                        )));
                    }
                    if !artifacts.contains(file) {
                        artifacts.push(file.clone());
                    }
                }
            }
        }
        Ok(artifacts)
    }

    fn block_failed_dependencies(&self) -> Result<bool> {
        let blocked = |project: &Project| {
            project
                .sessions
                .iter()
                .filter_map(|session| {
                    let job = session
                        .job
                        .as_ref()
                        .filter(|job| job.status == Status::Queued)?;
                    let failed = job
                        .after
                        .iter()
                        .find(|id| project.dependency_state(**id) == Dependency::Failed)?;
                    Some((session.id, *failed))
                })
                .collect::<HashMap<_, _>>()
        };
        if !self
            .snapshot()?
            .projects
            .iter()
            .any(|project| !blocked(project).is_empty())
        {
            return Ok(false);
        }
        self.change(|catalog| {
            let mut changed = false;
            for project in &mut catalog.projects {
                let failed = blocked(project);
                for session in &mut project.sessions {
                    if let Some(id) = failed.get(&session.id)
                        && let Some(job) = &mut session.job
                    {
                        job.status = Status::Blocked;
                        job.result = Some(JobResult {
                            text: format!("Задача заблокирована: шаг #{id} не завершился успешно."),
                            stop_reason: None,
                            truncated: false,
                            context: None,
                work_progress: None,
                        });
                        changed = true;
                    }
                }
            }
            Ok(changed)
        })
    }

    fn complete_job(
        &self,
        key: &SessionKey,
        mut status: Status,
        mut result: JobResult,
        candidates: &[workflow::Candidate],
    ) -> Result<Option<quality::Event>> {
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == key.project_id)
                .ok_or_else(|| missing("Project"))?;
            let session = project
                .sessions
                .iter_mut()
                .find(|session| session.id == key.project_session_id)
                .ok_or_else(|| missing("Task"))?;
            let job = session.job.as_mut().ok_or_else(|| missing("Task"))?;
            if job.status != Status::Running {
                return Ok(None);
            }
            let stage=job.workflow.as_ref().map_or(quality::Stage::Root,workflow::Workflow::quality_stage);
            let root_id=job.workflow_root().unwrap_or(session.id);
            let verdict=(status==Status::Completed).then(||job.workflow.as_ref().and_then(|flow|flow.quality_verdict(&result))).flatten();
            let raw_status=status;
            let next = if status == Status::Completed
                && let Some(workflow) = &job.workflow
            {
                match workflow.advance(&result, candidates) {
                    Ok(next) => next,
                    Err(reason) => {
                        status = Status::Failed;
                        result.text = format!("{reason}\n\n{}", result.text);
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            let event=(!job.external).then(||quality::Event{
                project_id:key.project_id,root_id,step_id:session.id,model:job.model.clone(),
                stage,classification:job.quality.unwrap_or_else(||quality::Classification::for_role(job.role)),
                status:quality::Outcome::from_status(raw_status,&result.text),
                verdict,context_tokens:job.dispatch.as_ref().and_then(|d|d.context_tokens),
                started_at_ms:0,elapsed_ms:0,
            });
            job.status = status;
            job.result = Some(result);
            let folder = session.folder.clone();
            let group = session.group.clone();
            let mut ids = Vec::with_capacity(next.len());
            for mut step in next {
                catalog.next_id += 1;
                step.job.after = step.after.into_iter().map(|index| ids[index]).collect();
                ids.push(catalog.next_id);
                project.sessions.push(Session {
                    id: catalog.next_id,
                    name: step.name,
                    group: group.clone(),
                    folder: folder.clone(),
                    archived: false,
                    mode: super::ChatMode::Work,
                    job: Some(step.job),
                });
            }
            Ok(event)
        })
    }

    fn replay_batch(&self, input: &Enqueue, origin: MessageOrigin, revision: Option<&str>) -> Result<Option<Vec<TaskView>>> {
        let catalog = self.snapshot()?;
        let project = catalog.projects.iter().find(|project| project.id == input.project_id)
            .ok_or_else(|| missing("Project"))?;
        project.ensure_active()?;
        existing_batch(project, input, origin, revision)
    }

    #[cfg(test)]
    fn enqueue(&self, input: Enqueue, origin: MessageOrigin) -> Result<Vec<TaskView>> {
        let revision = input.batch_revision()?;
        self.enqueue_with_revision(input, origin, revision)
    }

    fn enqueue_with_revision(&self, input: Enqueue, origin: MessageOrigin, revision: Option<String>) -> Result<Vec<TaskView>> {
        self.change(|catalog| {
            let project = catalog.projects.iter_mut().find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            // Repeat the comparison under the catalog mutation lock.
            if let Some(existing) = existing_batch(project, &input, origin, revision.as_deref())? {
                return Ok(existing);
            }
            // A multi-step batch or automatic workflow is one group by default.
            let group_name = if input.group_id.is_none() && input.group_name.is_none()
                && (input.group_brief.is_some() || input.tasks.len() > 1 || input.tasks.iter().any(|task| task.follow_up.is_some()))
            {
                input.tasks.first().map(|task| task.name.clone())
            } else {
                input.group_name
            };
            let group = choose_group(project, &mut catalog.next_id, input.group_id, group_name)?;
            super::group_context::initialize_brief(&mut catalog.group_memory, group.as_ref(), input.group_id, input.group_brief)?;
            let mut tasks = Vec::with_capacity(input.tasks.len());
            let mut keys = HashMap::new();
            for new in input.tasks {
                let name = checked_name(new.name)?;
                let folder = self.workspace(project, new.workspace.as_deref())?;
                catalog.next_id += 1;
                let mut after = Vec::new();
                for dependency in new.after {
                    let id = match dependency {
                        Prerequisite::Key(key) => *keys.get(&key).ok_or_else(|| {
                            invalid(format!(
                                "Поставьте задачу с ключом {key} перед её зависимыми задачами."
                            ))
                        })?,
                        Prerequisite::Id(id)
                            if project
                                .session(id)
                                .is_ok_and(|session| session.job.is_some()) =>
                        {
                            id
                        }
                        Prerequisite::Id(id) => {
                            return Err(invalid(format!(
                                "Задача #{id} отсутствует в этом проекте."
                            )));
                        }
                    };
                    if !after.contains(&id) {
                        after.push(id);
                    }
                }
                if let Some(key) = &new.key
                    && keys.insert(key.clone(), catalog.next_id).is_some()
                {
                    return Err(invalid(format!("Ключ задачи {key} повторяется в пакете.")));
                }
                let workflow = new
                    .follow_up
                    .map(|config| workflow::Workflow::new(catalog.next_id, config));
                let session = Session {
                    id: catalog.next_id,
                    group: group.clone(),
                    name,
                    folder,
                    archived: false,
                    mode: super::ChatMode::Work,
                    job: Some(Job {
                        model: new.model,
                        model_reason: new.model_reason,
                        quality:new.quality,
                        dispatch: None,
                        diagnostics: None,
                        parallel: new.parallel,
                        role: new.role,
                        chat_session_id: None,
                        origin,
                        status: Status::Queued,
                        batch_id: input.batch_id.clone(),
                        batch_revision: revision.clone(),
                        input: Some(Prompt {
                            prompt: new.prompt,
                            skills: new.skills,
                            context_tokens: new.context_tokens,
                            retry_prompt: None,
                        }),
                        result: None,
                        workflow,
                        key: new.key,
                        after,
                        external: new.external,
                        artifacts: Vec::new(),
                    }),
                };
                let mut task =
                    TaskView::from_session(project.id, &session).expect("new queue task");
                task.job.omit_payload();
                tasks.push(task);
                project.sessions.push(session);
            }
            Ok(tasks)
        })
    }

    fn query_tasks(&self, query: &Query) -> Result<Vec<TaskView>> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == query.project_id)
            .ok_or_else(|| missing("Project"))?;
        if let Some(id) = query.group_id
            && !project.sessions.iter().any(|session| session.group.as_ref().is_some_and(|group| group.id == id))
        {
            return Err(missing("Group"));
        }
        let mut tasks = project
            .sessions
            .iter()
            .filter(|session| query.group_id.is_none_or(|id| session.group.as_ref().is_some_and(|group| group.id == id)))
            .filter(|session| {
                query.task_ids.as_ref().is_none_or(|ids| {
                    ids.contains(&session.id)
                        || session
                            .job
                            .as_ref()
                            .and_then(|job| job.workflow.as_ref())
                            .is_some_and(|workflow| ids.contains(&workflow.root_id()))
                })
            })
            .filter_map(|session| TaskView::from_session(project.id, session))
            .collect::<Vec<_>>();
        if let Some(ids) = &query.task_ids
            && ids
                .iter()
                .any(|id| !tasks.iter().any(|task| task.project_session_id == *id))
        {
            return Err(missing("Task"));
        }
        for task in &mut tasks {
            task.job.input = None;
            task.job.batch_id = None;
            task.job.batch_revision = None;
            if let Some(workflow) = &mut task.job.workflow {
                workflow.omit_config();
            }
        }
        Ok(tasks)
    }

    fn await_snapshot(&self, input: &AwaitTasks) -> Result<AwaitSnapshot> {
        let catalog = self.snapshot()?;
        let project = catalog.projects.iter().find(|project| project.id == input.project_id)
            .ok_or_else(|| missing("Project"))?;
        if let Some(group_id) = input.group_id
            && !project.sessions.iter().any(|session| session.group.as_ref().is_some_and(|group| group.id == group_id))
        {
            return Err(missing("Group"));
        }
        let roots: Vec<u64> = project.sessions.iter()
            .filter(|session| session.job.is_some())
            .filter(|session| input.group_id.is_none_or(|id| session.group.as_ref().is_some_and(|group| group.id == id)))
            .filter(|session| input.task_ids.as_ref().is_none_or(|ids| ids.contains(&session.id)))
            .map(|session| session.id).collect();
        if roots.is_empty() || input.task_ids.as_ref().is_some_and(|ids| ids.iter().any(|id| !roots.contains(id))) {
            return Err(missing("Task"));
        }

        // The root's automatic review/fix children are committed together
        // with the previous result. Include all rounds, not just the root.
        let mut selected: HashSet<u64> = roots.iter().copied().collect();
        for session in &project.sessions {
            if session.job.as_ref().and_then(Job::workflow_root).is_some_and(|id| roots.contains(&id)) {
                selected.insert(session.id);
            }
        }
        let mut relevant = selected.clone();
        // Follow unresolved prerequisites outside the selection so a paused
        // ancestor or ready external step is surfaced instead of waiting forever.
        loop {
            let mut dependencies = HashSet::new();
            for session in &project.sessions {
                if !relevant.contains(&session.id) { continue; }
                let Some(job) = &session.job else { continue };
                if !matches!(job.status, Status::Queued | Status::Blocked) { continue; }
                for id in &job.after {
                    if project.dependency_state(*id) != Dependency::Ready {
                        dependencies.insert(*id);
                    }
                }
            }
            let before = relevant.len();
            relevant.extend(dependencies.iter().copied());
            for session in &project.sessions {
                if session.job.as_ref().and_then(Job::workflow_root).is_some_and(|id| dependencies.contains(&id)) {
                    relevant.insert(session.id);
                }
            }
            if relevant.len() == before { break; }
        }

        let mut attention = Vec::new();
        let mut tasks = Vec::new();
        let mut all_completed = true;
        for session in &project.sessions {
            if !relevant.contains(&session.id) { continue; }
            let Some(job) = &session.job else { continue };
            let external_ready = job.external && job.status == Status::Queued
                && job.after.iter().all(|id| project.dependency_state(*id) == Dependency::Ready);
            let action = match job.status {
                Status::ContextFull => Some("context_full"),
                Status::OutputLimit => Some("output_limit"),
                Status::Failed => Some("failed"),
                Status::Blocked => Some("blocked"),
                Status::Cancelled => Some("cancelled"),
                Status::Interrupted => Some("interrupted"),
                Status::Queued if external_ready => Some("external_ready"),
                _ => None,
            };
            if selected.contains(&session.id) && job.status != Status::Completed {
                all_completed = false;
            }
            if let Some(reason) = action {
                attention.push(AwaitAttention { project_session_id: session.id, reason });
            }
            let include_result = job.status != Status::Completed
                || (selected.contains(&session.id) && !input.known_completed_ids.contains(&session.id));
            tasks.push(AwaitTask {
                project_session_id: session.id,
                name: session.name.clone(),
                model: job.model.clone(),
                model_reason: job.model_reason.clone(),
                dispatch: job.dispatch.clone(),
                group_id: session.group.as_ref().map(|group| group.id),
                chat_session_id: job.chat_session_id,
                workflow_root_id: job.workflow_root(),
                role: job.workflow.as_ref().map_or(job.role, |flow| flow.role(job.role.unwrap_or(pi::Role::Implement))),
                status: job.status,
                publication_error: None,
                external: job.external,
                after: job.after.clone(),
                external_prompt: if external_ready { job.input.as_ref().map(|input| input.prompt.clone()) } else { None },
                result: if include_result { job.result.clone() } else { None },
                artifacts: job.artifacts.clone(),
            });
        }
        tasks.sort_by_key(|task| task.project_session_id);
        let reason = if !attention.is_empty() {
            Some(AwaitReason::AttentionRequired)
        } else if all_completed {
            Some(AwaitReason::Completed)
        } else { None };
        Ok(AwaitSnapshot {
            reason,
            outcome: AwaitOutcome {
                project_id: input.project_id,
                task_ids: roots,
                reason: reason.unwrap_or(AwaitReason::Timeout),
                attention,
                tasks,
            },
        })
    }

    fn ready_tasks(&self) -> Result<Vec<TaskView>> {
        let catalog = self.snapshot()?;
        let mut tasks = Vec::new();
        for project in &catalog.projects {
            for session in &project.sessions {
                let Some(_job) = session.job.as_ref().filter(|job| {
                    !project.archived && !session.archived && job.status == Status::Queued
                        && !job.external
                        && job
                            .after
                            .iter()
                            .all(|id| project.dependency_state(*id) == Dependency::Ready)
                }) else {
                    continue;
                };
                tasks.push(TaskView::from_session(project.id, session).expect("queued job"));
            }
        }
        tasks.sort_by_key(|task| task.project_session_id);
        Ok(tasks)
    }

    fn set_job(
        &self,
        key: &SessionKey,
        expected: &[Status],
        status: Status,
        result: Option<JobResult>,
    ) -> Result<bool> {
        self.set_job_with_dispatch(key, expected, status, result, None)
    }

    fn set_job_with_dispatch(&self,key:&SessionKey,expected:&[Status],status:Status,result:Option<JobResult>,dispatch:Option<DispatchInfo>) -> Result<bool> {
        self.change(|catalog| {
            let job = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == key.project_id)
                .and_then(|project| {
                    project
                        .sessions
                        .iter_mut()
                        .find(|session| session.id == key.project_session_id)
                })
                .and_then(|session| session.job.as_mut())
                .ok_or_else(|| missing("Task"))?;
            if !expected.contains(&job.status) {
                return Ok(false);
            }
            job.status = status;
            job.result = result;
            if let Some(dispatch)=dispatch {job.dispatch=Some(dispatch);}
            Ok(true)
        })
    }

    pub(in crate::server) fn recover_tasks(&self) -> Result<()> {
        let has_running = self
            .list()?
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .any(|session| {
                session
                    .job
                    .as_ref()
                    .is_some_and(|job| job.status == Status::Running)
            });
        if has_running {
            self.change(|catalog| {
                for job in catalog
                    .projects
                    .iter_mut()
                    .flat_map(|project| &mut project.sessions)
                    .filter_map(|session| session.job.as_mut())
                    .filter(|job| job.status == Status::Running)
                {
                    job.status = Status::Interrupted;
                    job.result = Some(JobResult {text:"Lyra restarted during execution. Inspect saved tool history and current files; continue explicitly in a fresh chat or cancel.".into(),stop_reason:Some("interrupted".into()),truncated:true,context:None,work_progress:None});
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[derive(PartialEq)]
enum Dependency {
    Ready,
    Waiting,
    Failed,
}

impl Project {
    fn dependency_state(&self, root: u64) -> Dependency {
        let Ok(session) = self.session(root) else {
            return Dependency::Failed;
        };
        let Some(root_job) = &session.job else {
            return Dependency::Failed;
        };
        let chain = self
            .sessions
            .iter()
            .filter_map(|session| session.job.as_ref())
            .filter(|job| {
                job.workflow
                    .as_ref()
                    .is_some_and(|flow| flow.root_id() == root)
            });
        let mut pending = false;
        for job in std::iter::once(root_job).chain(chain) {
            match job.status {
                Status::Completed => {}
                Status::Queued | Status::Running | Status::ContextFull | Status::OutputLimit | Status::Interrupted => pending = true,
                _ => return Dependency::Failed,
            }
        }
        if pending {
            Dependency::Waiting
        } else {
            Dependency::Ready
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folderless_queue_reserves_the_internal_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Folderless".into(), folders: Some(vec![]),
        }).unwrap();
        let jobs = store.enqueue(serde_json::from_value(serde_json::json!({
            "project_id": project.id,
            "tasks": [{"name": "First task", "model": "local", "prompt": "Create a folder"}]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        store.save(super::super::SaveProject {
            id: Some(project.id), name: "Renamed".into(), folders: Some(vec![]),
        }).unwrap();
        let job = &jobs[0];
        let catalog = store.list().unwrap();
        let saved = catalog.projects[0].session(job.project_session_id).unwrap();
        let task = store.task(project.id, Some(job.project_session_id), Some(&saved.folder)).unwrap();
        assert_eq!(task.workspace, saved.folder);
        assert!(task.workspace.is_dir());
        assert!(store.task(project.id, Some(job.project_session_id), Some(dir.path())).is_err());
    }
    use serde_json::json;

    #[test]
    fn old_saved_prompt_ignores_generation_cap_but_new_tasks_reject_it() {
        let old: Prompt = serde_json::from_value(json!({"prompt":"work","max_output_tokens":256})).unwrap();
        assert!(serde_json::to_value(old).unwrap().get("max_output_tokens").is_none());
        assert!(serde_json::from_value::<NewJob>(json!({"name":"work","model":"local","prompt":"work","max_output_tokens":256})).is_err());
    }

    #[test]
    fn await_snapshot_waits_for_automatic_review_and_omits_known_successes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": project.id,
            "tasks": [{"name":"Implement","model":"local","prompt":"Implement",
                "follow_up":{"review":{"model":"local","prompt":"Review"}}}]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let root = tasks[0].key();
        let mut query = AwaitTasks { project_id: project.id, group_id: None,
            task_ids: Some(vec![root.project_session_id]), timeout_seconds: 1,
            known_completed_ids: Vec::new() };
        let result = |text: &str| JobResult { text: text.into(), stop_reason: Some("stop".into()),
            truncated: false, context: None, work_progress: None };
        assert!(store.await_snapshot(&query).unwrap().reason.is_none());
        assert!(store.set_job(&root, &[Status::Queued], Status::Running, None).unwrap());
        store.complete_job(&root, Status::Completed, result("implemented"), &[]).unwrap();
        let snapshot = store.await_snapshot(&query).unwrap();
        assert!(snapshot.reason.is_none());
        assert_eq!(snapshot.outcome.tasks.len(), 2);
        let review = store.ready_tasks().unwrap().pop().unwrap().key();
        assert!(store.set_job(&review, &[Status::Queued], Status::Running, None).unwrap());
        store.complete_job(&review, Status::Completed,
            result(r#"local
{"status":"pass","summary":"verified"}"#), &[]).unwrap();
        query.known_completed_ids.push(root.project_session_id);
        let snapshot = store.await_snapshot(&query).unwrap();
        assert_eq!(snapshot.reason, Some(AwaitReason::Completed));
        assert!(snapshot.outcome.tasks[0].result.is_none());
        assert!(snapshot.outcome.tasks[1].result.is_some());
    }

    #[test]
    fn await_snapshot_surfaces_external_and_paused_ancestors_outside_selection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": project.id,
            "tasks": [
                {"name":"Generate","key":"external","external":true,"prompt":"Generate asset"},
                {"name":"Implement","key":"impl","model":"local","prompt":"Implement","after":["external"]},
                {"name":"Consume","model":"local","prompt":"Consume","after":["impl"]}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let query = AwaitTasks { project_id: project.id, group_id: None,
            task_ids: Some(vec![tasks[2].project_session_id]), timeout_seconds: 1,
            known_completed_ids: Vec::new() };
        let snapshot = store.await_snapshot(&query).unwrap();
        assert_eq!(snapshot.reason, Some(AwaitReason::AttentionRequired));
        assert_eq!(snapshot.outcome.attention[0].reason, "external_ready");
        assert_eq!(snapshot.outcome.tasks[0].external_prompt.as_deref(), Some("Generate asset"));
        assert!(store.set_job(&tasks[0].key(), &[Status::Queued], Status::Completed, None).unwrap());
        let impl_key = tasks[1].key();
        assert!(store.set_job(&impl_key, &[Status::Queued], Status::Running, None).unwrap());
        assert!(store.set_job(&impl_key, &[Status::Running], Status::OutputLimit, None).unwrap());
        let snapshot = store.await_snapshot(&query).unwrap();
        assert_eq!(snapshot.reason, Some(AwaitReason::AttentionRequired));
        assert_eq!(snapshot.outcome.attention[0].project_session_id, impl_key.project_session_id);
        assert_eq!(snapshot.outcome.attention[0].reason, "output_limit");
        assert!(store.set_job(&impl_key, &[Status::OutputLimit], Status::Cancelled, None).unwrap());
        let snapshot = store.await_snapshot(&query).unwrap();
        assert_eq!(snapshot.outcome.attention[0].reason, "cancelled");
    }

    #[tokio::test]
    async fn await_wakeup_ignores_unrelated_changes_and_observes_already_committed_revision() {
        let (tx, mut rx) = tokio::sync::watch::channel(Snapshot::new(None));
        let revision = rx.borrow_and_update().projects_revision();
        tx.send_modify(Snapshot::skills_changed);
        assert!(!wait_for_queue_change(&mut rx, revision,
            tokio::time::Instant::now() + Duration::from_millis(10)).await);
        // A queue commit between the snapshot read and registering the waiter
        // must wake it even though the event has already happened.
        tx.send_modify(Snapshot::projects_changed);
        assert!(wait_for_queue_change(&mut rx, revision,
            tokio::time::Instant::now() + Duration::from_secs(1)).await);
    }

    #[test]
    fn await_rejects_missing_scope_or_invalid_timeout() {
        let mut query = AwaitTasks { project_id: 1, group_id: None, task_ids: None,
            timeout_seconds: 1, known_completed_ids: Vec::new() };
        assert!(query.validate().is_err());
        query.task_ids = Some(vec![]);
        assert!(query.validate().is_err());
        query.task_ids = Some(vec![1]);
        assert!(query.validate().is_ok());
        query.timeout_seconds = MAX_AWAIT_SECONDS + 1;
        assert!(query.validate().is_err());
    }

    #[test]
    fn output_limit_pauses_dependents_and_can_resume_same_task_without_larger_context() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let store = Store::new(data.clone());
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": project.id,
            "tasks": [
                {"name":"Implement","key":"impl","model":"local","prompt":"Implement","context_tokens":4096},
                {"name":"Consumer","model":"local","prompt":"Consume","after":["impl"]}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let original = tasks[0].key();
        assert!(store.set_job(&original, &[Status::Queued], Status::Running, None).unwrap());
        let paused = serde_json::from_value(json!({
            "text":"Partial","stop_reason":"length","truncated":true,
            "context":{"context_tokens":4096},
            "work_progress":{"generation_stop_reason":"length","confirmation_status":"unconfirmed",
                "handoff_complete":false,"continuation_attempts":2,"confirmed_mutation_count":1,
                "recent_mutations":[{"tool":"write","path":"result.txt"}]}
        })).unwrap();
        store.complete_job(&original, Status::OutputLimit, paused, &[]).unwrap();
        let store = Store::new(data);
        assert!(!store.block_failed_dependencies().unwrap());
        assert!(store.ready_tasks().unwrap().is_empty());
        let catalog = store.list().unwrap();
        let persisted = catalog.projects[0].sessions[0].job.as_ref().unwrap().result.as_ref().unwrap();
        assert!(persisted.work_progress.is_some());
        let retry = store.retry_task(Retry {
            project_id: project.id, project_session_id: original.project_session_id,
            context_tokens: None, fresh_chat: false, prompt: "Inspect result.txt and finish remaining work.".into(),
        }).unwrap();
        assert_eq!(retry.project_session_id, original.project_session_id);
        assert_eq!(store.ready_tasks().unwrap().len(), 1);
        assert!(store.set_job(&original, &[Status::Queued], Status::Running, None).unwrap());
        assert!(store.set_job(&original, &[Status::Running], Status::Completed, None).unwrap());
        assert_eq!(store.ready_tasks().unwrap().len(), 1);
        assert_eq!(store.ready_tasks().unwrap()[0].key().project_session_id, tasks[1].key().project_session_id);
    }

    #[test]
    fn unfinished_worker_does_not_release_dependents_or_automatic_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": project.id,
            "tasks": [
                {"name":"Design","key":"design","model":"local","prompt":"Design",
                 "follow_up":{"review":{"model":"reviewer","prompt":"Review design"}}},
                {"name":"Implementation","model":"local","prompt":"Implement","after":["design"]}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let design = tasks[0].key();
        assert!(store.set_job(&design, &[Status::Queued], Status::Running, None).unwrap());
        store.complete_job(&design, Status::Blocked, JobResult {
            text: "I will now create the design".into(),
            stop_reason: Some("task_incomplete".into()),
            truncated: false,
            context: None,
                work_progress: None,
        }, &[]).unwrap();
        assert!(store.ready_tasks().unwrap().is_empty());
        assert!(store.block_failed_dependencies().unwrap());
        let catalog = store.list().unwrap();
        let project = &catalog.projects[0];
        assert_eq!(project.sessions.len(), 2);
        assert!(project.sessions[0].job.as_ref().unwrap().status == Status::Blocked);
        assert!(project.sessions[1].job.as_ref().unwrap().status == Status::Blocked);
    }

    #[test]
    fn dependency_text_is_available_before_consumer_dispatch_without_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": project.id, "group_name": "API",
            "group_brief": "Keep the API stable",
            "tasks": [
                {"name":"Design","key":"design","external":true,"prompt":"Define the API"},
                {"name":"Backend","model":"local","prompt":"Implement design","after":["design"]},
                {"name":"Frontend","model":"local","prompt":"Use design","after":["design"]}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let design = tasks[0].project_session_id;
        let backend = tasks[1].project_session_id;
        assert!(store.ready_tasks().unwrap().is_empty());
        assert!(!store.handoff_for(project.id, backend).unwrap().unwrap().markdown().contains("GET /items"));
        store.complete_external(serde_json::from_value(json!({
            "project_id": project.id, "project_session_id": design, "succeeded": true,
            "summary": "GET /items returns an array", "artifacts": []
        })).unwrap()).unwrap();
        assert_eq!(store.ready_tasks().unwrap().len(), 2);
        for task in &tasks[1..] {
            let snapshot = store.handoff_for(project.id, task.project_session_id).unwrap().unwrap();
            let markdown = snapshot.markdown();
            assert!(markdown.contains("Keep the API stable"));
            assert!(markdown.contains("GET /items returns an array"));
            assert!(markdown.contains("completed; prerequisite"));
            assert!(snapshot.excerpt(4096).contains("GET /items returns an array"));
        }
    }

    #[test]
    fn queued_handoff_includes_transitive_prerequisites_not_unrelated_results() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id:None,name:"Project".into(),folders:Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks=store.enqueue(serde_json::from_value(json!({
            "project_id":project.id,"group_name":"Feature","group_brief":"Shared goal",
            "tasks":[
                {"name":"A","key":"a","external":true,"prompt":"Design"},
                {"name":"B","key":"b","external":true,"prompt":"Refine","after":["a"]},
                {"name":"Unrelated","external":true,"prompt":"Other"},
                {"name":"Consumer","model":"local","prompt":"Implement","after":["b"]}
            ]
        })).unwrap(),MessageOrigin::Orchestrator).unwrap();
        for (i,summary) in ["Original contract","Refined contract","Unrelated result"].iter().enumerate() {
            store.complete_external(serde_json::from_value(json!({
                "project_id":project.id,"project_session_id":tasks[i].project_session_id,
                "succeeded":true,"summary":summary,"artifacts":[]
            })).unwrap()).unwrap();
        }
        let snapshot=store.handoff_for(project.id,tasks[3].project_session_id).unwrap().unwrap();
        let excerpt=snapshot.excerpt(8192);
        assert!(excerpt.contains("Original contract"));
        assert!(excerpt.contains("Refined contract"));
        assert!(!excerpt.contains("Unrelated result"));
        assert!(snapshot.markdown().contains("Unrelated result"));
    }

    #[test]
    fn groups_can_span_batches_and_are_project_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(),
            folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let input = |group: serde_json::Value| {
            let mut value = json!({
                "project_id": project.id,
                "tasks": [{"name":"Step","model":"local","prompt":"Do it"}]
            });
            value.as_object_mut().unwrap().extend(group.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        };
        let first = store.enqueue(input(json!({"group_name":"Feature"})), MessageOrigin::Lyra).unwrap();
        let id = first[0].group.as_ref().unwrap().id;
        let second = store.enqueue(input(json!({"group_id":id})), MessageOrigin::Lyra).unwrap();
        assert_eq!(second[0].group.as_ref().unwrap().id, id);
        assert_eq!(second[0].group.as_ref().unwrap().name, "Feature");
        assert!(store.enqueue(input(json!({"group_id":99999})), MessageOrigin::Lyra).is_err());
        let query = serde_json::from_value(json!({"project_id":project.id,"group_id":id})).unwrap();
        assert_eq!(store.query_tasks(&query).unwrap().len(), 2);
    }

    #[test]
    fn interrupted_task_waits_for_explicit_fresh_retry_and_preserves_contract() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id":project.id,
            "tasks":[
                {"name":"Implement","key":"impl","model":"local","prompt":"Original contract","model_reason":"Fits current scope"},
                {"name":"Consumer","model":"local","prompt":"Consume","after":["impl"]}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let key = tasks[0].key();
        assert!(store.set_job(&key, &[Status::Queued], Status::Running, None).unwrap());
        store.recover_tasks().unwrap();
        assert!(!store.block_failed_dependencies().unwrap());
        assert!(store.ready_tasks().unwrap().is_empty());
        let retry = |fresh_chat| Retry {
            project_id:project.id, project_session_id:tasks[0].project_session_id,
            context_tokens:None, fresh_chat, prompt:"Inspect existing edits and finish".into(),
        };
        assert!(store.retry_task(retry(false)).is_err());
        let retried = store.retry_task(retry(true)).unwrap();
        assert_eq!(retried.project_session_id, tasks[0].project_session_id);
        assert!(retried.job.chat_session_id.is_some());
        let ready = store.ready_tasks().unwrap();
        assert_eq!(ready.len(), 1);
        let job = &ready[0].job;
        let input = job.input.as_ref().unwrap();
        assert_eq!(input.prompt, "Original contract");
        assert!(input.retry_prompt.as_ref().unwrap().contains("Inspect existing edits"));
        assert_eq!(job.model_reason.as_deref(), Some("Fits current scope"));
        assert!(store.set_job(&key, &[Status::Queued], Status::Running, None).unwrap());
        store.recover_tasks().unwrap();
        assert!(store.set_job(&key, &[Status::Interrupted], Status::Cancelled, None).unwrap());
        assert!(store.retry_task(retry(true)).is_err());
        assert!(store.block_failed_dependencies().unwrap());
    }

    #[test]
    fn warm_dispatch_is_bounded_to_independent_serial_batch_steps() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(super::super::SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        store.enqueue(serde_json::from_value(json!({
            "project_id":project.id, "batch_id":"batch",
            "tasks":[
                {"name":"A","model":"cold","prompt":"A"},
                {"name":"B","model":"warm","prompt":"B"},
                {"name":"C","model":"warm","prompt":"C"}
            ]
        })).unwrap(), MessageOrigin::Orchestrator).unwrap();
        let mut ready=store.ready_tasks().unwrap();
        assert_eq!(ready.len(),3);
        let warm=|task:&TaskView|task.job.model=="warm";
        assert_eq!(preferred_ready_index(&ready,None,warm),Some(1));
        assert_eq!(preferred_ready_index(&ready,Some(ready[0].project_session_id),warm),None);
        ready[1].job.parallel=true;
        assert_eq!(preferred_ready_index(&ready,None,warm),None);
        ready[1].job.parallel=false;
        ready[1].job.role=Some(pi::Role::Review);
        assert_eq!(preferred_ready_index(&ready,None,warm),None);
        ready[1].job.role=None;
        ready[1].job.batch_id=Some("other".into());
        assert_eq!(preferred_ready_index(&ready,None,warm),None);
    }

    #[test]
    fn fresh_retry_keeps_the_task_identity_scope_and_waiting_dependents() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let store = Store::new(data.clone());
        let project = store
            .save(super::super::SaveProject {
                id: None,
                name: "Test project".into(),
                folders: Some(vec![dir.path().to_path_buf()]),
            })
            .unwrap();
        let id = project.id;
        let tasks = store.enqueue(serde_json::from_value(json!({
            "project_id": id,
            "tasks": [
                {"key": "edit", "name": "Edit", "model": "local", "prompt": "Edit",
                    "parallel": true, "context_tokens": 4096},
                {"name": "Check", "model": "local", "prompt": "Check", "after": ["edit"]}
            ]
        })).unwrap(), MessageOrigin::Lyra).unwrap();
        let original = tasks[0].key();
        assert!(
            store
                .set_job(&original, &[Status::Queued], Status::Running, None)
                .unwrap()
        );
        let overflow = serde_json::from_value(json!({
            "text": "Full", "stop_reason": "context_full", "truncated": true,
            "context": {"context_tokens": 4096, "notice": "full"}
        }))
        .unwrap();
        store
            .complete_job(&original, Status::ContextFull, overflow, &[])
            .unwrap();

        let store = Store::new(data);
        assert!(!store.block_failed_dependencies().unwrap());
        assert!(store.ready_tasks().unwrap().is_empty());
        let retry = |fresh_chat| Retry {
            project_id: id,
            project_session_id: original.project_session_id,
            context_tokens: None,
            fresh_chat,
            prompt: "Continue with a compact handoff.".into(),
        };
        assert!(store.retry_task(retry(false)).is_err());
        let retried = store.retry_task(retry(true)).unwrap();
        assert_eq!(retried.project_session_id, original.project_session_id);
        let new_chat = retried.job.chat_session_id.unwrap();
        assert_ne!(new_chat, original.project_session_id);
        assert_eq!(retried.group.as_ref().unwrap().id, tasks[0].group.as_ref().unwrap().id);
        let catalog = store.list().unwrap();
        let project = &catalog.projects[0];
        assert!(project.has_pending_task(new_chat));
        assert_eq!(project.session(new_chat).unwrap().group.as_ref().unwrap().id, tasks[0].group.as_ref().unwrap().id);
        assert_eq!(
            project.session(new_chat).unwrap().folder,
            project.session(original.project_session_id).unwrap().folder
        );
        assert!(!store.session_file(new_chat).exists());
        let ready = store.ready_tasks().unwrap();
        assert_eq!(ready.len(), 1);
        let job = &ready[0].job;
        assert!(job.parallel);
        assert_eq!(
            job.input.as_ref().unwrap().context_tokens,
            NonZeroU32::new(4096)
        );

        assert!(
            store
                .set_job(&original, &[Status::Queued], Status::Running, None)
                .unwrap()
        );
        assert!(
            store
                .set_job(&original, &[Status::Running], Status::Completed, None)
                .unwrap()
        );
        assert_eq!(
            store.ready_tasks().unwrap()[0].project_session_id,
            tasks[1].project_session_id
        );
    }

    #[test]
    fn batch_fixes_keep_dependencies_and_gate_the_next_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store
            .save(super::super::SaveProject {
                id: None,
                name: "Test project".into(),
                folders: Some(vec![dir.path().to_path_buf()]),
            })
            .unwrap();
        let id = project.id;
        let [root]: [TaskView; 1] = store
            .enqueue(
                serde_json::from_value(json!({
                    "project_id": id,
                    "tasks": [{
                        "name": "Implementation", "model": "local", "prompt": "Implement",
                        "follow_up": {"review": {"model": "reviewer", "prompt": "Review"}}
                    }],
                }))
                .unwrap(),
                MessageOrigin::Orchestrator,
            )
            .unwrap()
            .try_into()
            .ok()
            .unwrap();
        let finish = |task: &TaskView, text: &str, candidates: &[workflow::Candidate]| {
            let key = task.key();
            assert!(
                store
                    .set_job(&key, &[Status::Queued], Status::Running, None)
                    .unwrap()
            );
            store
                .complete_job(
                    &key,
                    Status::Completed,
                    JobResult {
                        text: text.into(),
                        stop_reason: None,
                        truncated: false,
                        context: None,
                work_progress: None,
                    },
                    candidates,
                )
                .unwrap();
        };
        let ready = || {
            store
                .ready_tasks()
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>()
        };
        finish(&root, "implemented", &[]);
        let review = ready().pop().unwrap();
        assert_eq!(review.job.origin.as_str(), "lyra");
        assert_eq!(store.workflow_origin(id, root.project_session_id).unwrap().as_str(), "orchestrator");
        let candidate = workflow::test_candidate("local");
        finish(
            &review,
            r#"reviewer
{"status":"fixes","findings":[
    {"location":"a","issue":"first","instructions":"Read a; preserve the public contract; add a missing guard before returning.","check":"check a","model":"local"},
    {"location":"b","issue":"second","check":"check b","model":"local"},
    {"location":"a again","issue":"third","check":"check a again","model":"local","after":[1,2]}
]}"#,
            &[candidate],
        );
        let [first, second]: [TaskView; 2] = ready().try_into().ok().unwrap();
        assert!(first.job.parallel && second.job.parallel);
        let prompt = &first.job.input.as_ref().unwrap().prompt;
        assert!(prompt.contains("Read a; preserve the public contract; add a missing guard before returning."));
        assert!(prompt.contains("## Acceptance and verification\ncheck a"));
        assert!(second.job.input.as_ref().unwrap().prompt.contains("Legacy finding without a separate correction plan"));
        assert!(first.job.after.is_empty() && second.job.after.is_empty());

        let pass = "local\n{\"status\":\"pass\",\"summary\":\"fixed\"}";
        finish(&second, pass, &[]);
        assert_eq!(ready()[0].project_session_id, first.project_session_id);
        finish(&first, pass, &[]);
        let [third]: [TaskView; 1] = ready().try_into().ok().unwrap();
        assert_eq!(
            third.job.after,
            [first.project_session_id, second.project_session_id]
        );
        finish(&third, pass, &[]);
        let [next_review]: [TaskView; 1] = ready().try_into().ok().unwrap();
        assert_eq!(next_review.job.after.len(), 3);
        assert!(next_review.job.workflow.unwrap().is_review());
    }
}
