use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};
use lyra_protocol::work_activity::{ToolActivity, ToolPhase, MAX_TOOL_ACTIVITY, push_recent};

use crate::{benchmark, ollama::ModelAction};

pub(crate) const CHAT_THINKING_LIMIT: usize = 24_000;
const CHAT_TEXT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AiAction {
    Request,
    Description,
    #[serde(untagged)]
    Model(ModelAction),
}

#[derive(Serialize)]
pub struct Snapshot {
    model: Option<String>,
    closed: bool,
    delegated_model: Option<String>,
    delegations: BTreeMap<u64, Delegation>,
    chat_context: BTreeMap<u64, ContextNotice>,
    chat_errors: BTreeSet<u64>,
    chat_completed: BTreeSet<u64>,
    task_save_errors: BTreeMap<u64, String>,
    #[serde(skip)]
    next_delegation: u64,
    ai_model_actions: BTreeMap<String, AiAction>,
    pinned: Option<bool>,
    model_action: Option<ModelAction>,
    operation_model: Option<String>,
    model_error: Option<String>,
    benchmark_running: bool,
    benchmark_profile_running: bool,
    benchmark_stop_requested: bool,
    benchmark_stage: Option<benchmark::Stage>,
    benchmark_trial: Option<(usize,usize,String)>,
    benchmark_batch: Option<BenchmarkBatch>,
    benchmark_revision: u64,
    metrics_revision: u64,
    sessions_revision: u64,
    commands_revision: u64,
    projects_revision: u64,
    skills_revision: u64,
    mcp_servers_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum BenchmarkBatchState {
    Pending, Running, Finished, Failed, Stopped, Skipped,
}

#[derive(Debug, Serialize)]
struct BenchmarkBatchEntry {
    model: String,
    state: BenchmarkBatchState,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct BenchmarkBatch {
    active: bool,
    current: usize,
    entries: Vec<BenchmarkBatchEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct LiveTool {
    pub id: String,
    pub name: String,
    pub phase: &'static str,
    pub target: String,
    pub argument_bytes: u64,
    pub generation_ms: Option<u64>,
    pub preview: String,
    pub preview_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunPhase {
    Preparing,
    PreparingProvider,
    ConnectingWorkspace,
    PreparingPi,
    StartingPi,
    AwaitingProvider,
    AwaitingFirstToken,
    Generating,
    Finishing,
}

/// Bounded, volatile projection of a single queued worker. No tool arguments,
/// paths, or opaque provider items are included.
#[derive(Serialize)]
pub(crate) struct WorkPreview {
    remote_task_id: u64,
    phase: RunPhase,
    text: String,
    reasoning: String,
    truncated: bool,
    tools: Vec<ToolActivity>,
}

#[derive(Serialize)]
struct PhaseTiming {
    phase: RunPhase,
    elapsed_ms: u64,
}

#[derive(Serialize)]
struct Delegation {
    phase: RunPhase,
    phase_history: Vec<PhaseTiming>,
    #[serde(skip)]
    phase_started: Instant,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_selection: Option<ContextSelection>,

    model: String,
    project_session_id: Option<u64>,
    stopping: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_notice: Option<ContextNotice>,
    #[serde(skip_serializing_if = "String::is_empty")]
    thinking: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    live_text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    live_tools: Vec<LiveTool>,
    #[serde(skip)]
    recent_tools: Vec<ToolActivity>,
    history_revision: u64,
    #[serde(skip)]
    exclusive: bool,
    #[serde(skip)]
    writes: Vec<PathBuf>,
    #[serde(skip)]
    parallel: bool,
    #[serde(skip)]
    context_tokens: Option<u32>,
}

#[derive(Serialize)]
struct ContextSelection {
    tokens: u32,
    source: String,
    reason: String,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextNotice {
    NearLimit,
    Compacting,
    Compacted,
    Full,
}

#[derive(Clone, Copy)]
pub enum DelegationScope {
    Project {
        session_id: Option<u64>,
        work: bool,
    },
    Queued {
        session_id: u64,
        parallel: bool,
        context_tokens: Option<u32>,
        max_tasks: usize,
        max_models: usize,
    },
}

use lyra_workspace::{path_key, paths_overlap};

impl Snapshot {
    pub fn new(model: Option<String>) -> Self {
        Self {
            model,
            closed: false,
            delegated_model: None,
            delegations: BTreeMap::new(),
            chat_context: BTreeMap::new(),
            chat_errors: BTreeSet::new(),
            chat_completed: BTreeSet::new(),
            task_save_errors: BTreeMap::new(),
            next_delegation: 0,
            ai_model_actions: BTreeMap::new(),
            pinned: None,
            model_action: None,
            operation_model: None,
            model_error: None,
            benchmark_running: false,
            benchmark_profile_running: false,
            benchmark_stop_requested: false,
            benchmark_stage: None,
            benchmark_trial: None,
            benchmark_batch: None,
            benchmark_revision: 0,
            metrics_revision: 0,
            sessions_revision: 0,
            commands_revision: 0,
            projects_revision: 0,
            skills_revision: 0,
            mcp_servers_revision: 0,
        }
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn closed(&self) -> bool {
        self.closed
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn busy(&self) -> bool {
        self.closed
            || self.delegated_model.is_some()
            || self.model_action.is_some()
            || self.benchmark_running
    }

    pub fn select_model(&mut self, model: String) -> bool {
        if self.busy() {
            return false;
        }
        self.model = Some(model);
        self.pinned = None;
        self.model_error = None;
        true
    }

    fn delegation_params(&self, model: &str, scope: DelegationScope) -> Option<(Option<u64>, bool, bool, Option<u32>)> {
        if self.closed || self.model_action.is_some() || self.benchmark_running {
            return None;
        }
        let (project_session_id, exclusive, parallel, context_tokens) = match scope {
            DelegationScope::Project { session_id, work } => {
                (session_id, work, false, None)
            }
            DelegationScope::Queued {
                session_id,
                parallel,
                context_tokens,
                max_tasks,
                max_models,
            } => {
                let exclusive = !parallel;
                if !exclusive {
                    let mut models = BTreeSet::from([(model, context_tokens)]);
                    let mut active_tasks = 0;
                    for active in self
                        .delegations
                        .values()
                        .filter(|active| active.parallel)
                    {
                        active_tasks += 1;
                        models.insert((active.model.as_str(), active.context_tokens));
                    }
                    if active_tasks >= max_tasks || models.len() > max_models {
                        return None;
                    }
                }
                (Some(session_id), exclusive, parallel, context_tokens)
            }
        };
        if self.delegations.values().any(|active| {
            exclusive
                || active.exclusive
                || project_session_id.is_some() && active.project_session_id == project_session_id
        }) {
            return None;
        }
        Some((project_session_id, exclusive, parallel, context_tokens))
    }

    pub fn can_begin_delegation(&self, model: &str, scope: DelegationScope) -> bool {
        self.delegation_params(model, scope).is_some()
    }

    pub fn active_delegation_count(&self) -> usize {
        self.delegations.len()
    }

    pub fn active_context_profiles(&self) -> Vec<(String, Option<u32>)> {
        self.delegations.values().map(|active| (active.model.clone(), active.context_tokens)).collect()
    }

    pub fn active_context_for_model(&self, model: &str) -> Option<Option<u32>> {
        self.delegations.values().find(|active| active.model == model)
            .map(|active| active.context_tokens)
    }

    pub(crate) fn set_delegation_phase(&mut self, id: u64, phase: RunPhase) -> bool {
        let Some(active) = self.delegations.get_mut(&id) else { return false; };
        if active.phase == phase { return false; }
        let now = Instant::now();
        let elapsed_ms = active.phase_started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        if active.phase_history.len() >= 32 { active.phase_history.remove(0); }
        active.phase_history.push(PhaseTiming { phase: active.phase, elapsed_ms });
        active.phase_started = now;
        active.phase = phase;
        true
    }

    pub(crate) fn set_context_selection(&mut self, id: u64, tokens: u32, source: &str, reason: &str) {
        if let Some(active) = self.delegations.get_mut(&id) {
            active.context_selection = Some(ContextSelection { tokens, source: source.to_owned(), reason: reason.to_owned() });
        }
    }

    pub fn set_delegation_context_tokens(&mut self, id: u64, tokens: Option<u32>) {
        if let Some(active) = self.delegations.get_mut(&id) {
            active.context_tokens = tokens;
        }
    }

    pub fn begin_delegation(&mut self, model: &str, scope: DelegationScope) -> Option<u64> {
        let (project_session_id, exclusive, parallel, context_tokens) =
            self.delegation_params(model, scope)?;
        self.next_delegation += 1;
        if let Some(session) = project_session_id {
            self.chat_context.remove(&session);
            self.chat_errors.remove(&session);
            self.chat_completed.remove(&session);
        }
        self.delegated_model.get_or_insert_with(|| model.to_owned());
        self.delegations.insert(
            self.next_delegation,
            Delegation {
                phase: RunPhase::Preparing,
                phase_history: Vec::new(),
                phase_started: Instant::now(),
                context_selection: None,
                model: model.to_owned(),
                project_session_id,
                stopping: false,
                context_notice: None,
                thinking: String::new(),
                live_text: String::new(),
                live_tools: Vec::new(),
                recent_tools: Vec::new(),
                history_revision: 0,
                exclusive,
                writes: Vec::new(),
                parallel,
                context_tokens,
            },
        );
        Some(self.next_delegation)
    }

    /// Called before a guarded mutation. Locks are held until the delegation ends.
    /// Never wait for another owner: returning a conflict avoids agent deadlocks.
    pub fn claim_file(&mut self, id: u64, path: &Path) -> Result<bool, String> {
        let key = path_key(path);
        let own = self.delegations.get(&id).ok_or("FILE_LOCKED: run is no longer active")?;
        if self.closed || own.stopping {
            return Err("FILE_LOCKED: run is stopping".into());
        }
        if own.writes.contains(&key) { return Ok(false); }
        for (other_id, active) in &self.delegations {
            if *other_id != id && active.writes.iter().any(|other| paths_overlap(other, &key)) {
                let owner = active.project_session_id.map_or_else(
                    || format!("run #{other_id}"), |session| format!("task/chat #{session}"));
                return Err(format!("FILE_LOCKED: {} is held by {owner}. Continue independent work or report a dependency. Do not wait in a loop or bypass through run_command.", path.display()));
            }
        }
        self.delegations.get_mut(&id).expect("active delegation").writes.push(key);
        Ok(true)
    }

    pub fn release_file(&mut self, id: u64, path: &Path) -> bool {
        let Some(active) = self.delegations.get_mut(&id) else { return false; };
        let key = path_key(path);
        let before = active.writes.len();
        active.writes.retain(|other| *other != key);
        before != active.writes.len()
    }

    pub fn stop_project_delegation(&mut self, id: u64, session_id: u64) -> bool {
        let Some(active) = self
            .delegations
            .get_mut(&id)
            .filter(|active| active.project_session_id == Some(session_id) && !active.stopping)
        else {
            return false;
        };
        active.stopping = true;
        true
    }

    pub fn delegation_stopping(&self, id: u64) -> bool {
        self.delegations
            .get(&id)
            .is_some_and(|active| active.stopping)
    }

    pub fn project_chat_active(&self, session: u64) -> bool {
        self.delegations.values().any(|active| active.project_session_id == Some(session))
    }

    pub fn has_delegation(&self, id: u64) -> bool {
        self.delegations.contains_key(&id)
    }

    pub fn finish_delegation(&mut self, id: u64, succeeded: bool) {
        if let Some(active) = self.delegations.remove(&id) {
            self.delegated_model = self
                .delegations
                .values()
                .next()
                .map(|active| active.model.clone());
            if let Some(session) = active.project_session_id {
                if succeeded && !active.stopping {
                    self.chat_completed.insert(session);
                } else if !active.stopping {
                    self.chat_errors.insert(session);
                }
                if let Some(notice @ (ContextNotice::NearLimit | ContextNotice::Full)) =
                    active.context_notice
                {
                    self.chat_context.insert(session, notice);
                }
                self.projects_changed();
            }
            if succeeded {
                self.record_model_action(active.model, Some(AiAction::Request));
            }
        }
        self.metrics_revision += 1;
    }

    pub(crate) fn project_work_preview(&self, session_id: u64) -> Option<WorkPreview> {
        let active = self.delegations.values()
            .find(|active| active.project_session_id == Some(session_id))?;
        let text_end = active.live_text.floor_char_boundary(active.live_text.len().min(24_000));
        let thinking_end = active.thinking.floor_char_boundary(active.thinking.len().min(8_000));
        let active_tools: Vec<_> = active.live_tools.iter().filter_map(|tool| {
            let phase = match tool.phase {
                "generating" => ToolPhase::Generating,
                "queued" => ToolPhase::Queued,
                "executing" => ToolPhase::Executing,
                _ => return None,
            };
            ToolActivity::new(&tool.name, phase)
        }).take(MAX_TOOL_ACTIVITY).collect();
        let recent_start = active.recent_tools.len().saturating_sub(MAX_TOOL_ACTIVITY - active_tools.len());
        let tools = active.recent_tools[recent_start..].iter().cloned().chain(active_tools).collect();
        Some(WorkPreview {
            remote_task_id: session_id,
            phase: active.phase,
            text: active.live_text[..text_end].to_owned(),
            reasoning: active.thinking[..thinking_end].to_owned(),
            truncated: text_end < active.live_text.len() || thinking_end < active.thinking.len(),
            tools,
        })
    }

    pub fn project_context_notice(&self, session_id: u64) -> Option<ContextNotice> {
        self.delegations
            .values()
            .find(|active| active.project_session_id == Some(session_id))?
            .context_notice
    }

    pub fn context_notice(&self, id: u64) -> Option<ContextNotice> {
        self.delegations.get(&id)?.context_notice
    }

    pub fn delegation_context(&mut self, id: u64, notice: ContextNotice) -> bool {
        let Some(active) = self.delegations.get_mut(&id) else {
            return false;
        };
        if active.context_notice == Some(notice) {
            return false;
        }
        active.context_notice = Some(notice);
        true
    }

    pub fn chat_history_changed(&mut self, id: u64) -> bool {
        let Some(active) = self
            .delegations
            .get_mut(&id)
            .filter(|active| active.project_session_id.is_some())
        else {
            return false;
        };
        active.history_revision += 1;
        true
    }

    pub(crate) fn set_chat_tools(&mut self, id: u64, tools: Vec<LiveTool>) -> bool {
        let Some(active) = self.delegations.get_mut(&id).filter(|active| active.project_session_id.is_some()) else {
            return false;
        };
        if active.live_tools == tools { return false; }
        active.live_tools = tools;
        true
    }

    pub(crate) fn record_chat_tool_return(&mut self, id: u64, name: &str) -> bool {
        let Some(active) = self.delegations.get_mut(&id).filter(|active| active.project_session_id.is_some()) else { return false; };
        let Some(item) = ToolActivity::new(name, ToolPhase::Returned) else { return false; };
        push_recent(&mut active.recent_tools, item);
        true
    }

    // A bounded preview only; the validated session remains authoritative.
    pub(crate) fn append_chat_text(&mut self, id: u64, delta: &str) -> bool {
        let Some(active) = self.delegations.get_mut(&id).filter(|active| active.project_session_id.is_some()) else { return false; };
        let end = delta.floor_char_boundary(CHAT_TEXT_LIMIT.saturating_sub(active.live_text.len()));
        if end == 0 { return false; }
        active.live_text.push_str(&delta[..end]);
        true
    }

    pub(crate) fn clear_chat_text(&mut self, id: u64) -> bool {
        let Some(active) = self.delegations.get_mut(&id) else { return false; };
        if active.live_text.is_empty() { return false; }
        active.live_text.clear();
        true
    }

    pub fn clear_chat_thinking(&mut self, id: u64) -> bool {
        let Some(active) = self.delegations.get_mut(&id) else {
            return false;
        };
        if active.thinking.is_empty() {
            return false;
        }
        active.thinking.clear();
        true
    }

    pub fn append_chat_thinking(&mut self, id: u64, delta: &str, new_message: bool) -> bool {
        let Some(active) = self
            .delegations
            .get_mut(&id)
            .filter(|active| active.project_session_id.is_some())
        else {
            return false;
        };
        let separator = if new_message && !active.thinking.is_empty() {
            "\n\n"
        } else {
            ""
        };
        let remaining = CHAT_THINKING_LIMIT.saturating_sub(active.thinking.len() + separator.len());
        let end = delta.floor_char_boundary(remaining);
        if end == 0 {
            return false;
        }
        active.thinking.push_str(separator);
        active.thinking.push_str(&delta[..end]);
        true
    }

    pub fn begin_model_action(&mut self, model: String, action: ModelAction) -> bool {
        if self.busy() {
            return false;
        }
        self.model_action = Some(action);
        self.operation_model = Some(model);
        self.model_error = None;
        true
    }

    pub fn finish_model_action(
        &mut self,
        action: ModelAction,
        result: &Result<bool, String>,
        ai_action: Option<AiAction>,
    ) {
        self.model_action = None;
        self.metrics_revision += 1;
        match result {
            Ok(true) => {
                if self.operation_model == self.model && !matches!(action, ModelAction::Load) {
                    self.pinned = Some(matches!(action, ModelAction::Pin));
                }
                if let Some(model) = self.operation_model.clone() {
                    self.record_model_action(model, ai_action);
                }
            }
            Ok(false) => {}
            Err(error) => self.model_error = Some(error.clone()),
        }
    }

    pub fn begin_benchmark(&mut self, model: String) -> bool {
        if self.busy() {
            return false;
        }
        self.benchmark_running = true;
        self.benchmark_profile_running = false;
        self.benchmark_stop_requested = false;
        self.benchmark_stage = Some(benchmark::Stage::Preparing);
        self.benchmark_trial=None;
        self.benchmark_batch = None;
        self.operation_model = Some(model);
        self.model_error = None;
        true
    }

    pub fn begin_benchmark_profile(&mut self, model: String) -> bool {
        if !self.begin_benchmark(model) { return false; }
        self.benchmark_profile_running = true;
        true
    }

    pub(crate) fn benchmark_batch(&self) -> Option<&BenchmarkBatch> {
        self.benchmark_batch.as_ref()
    }

    pub(crate) fn begin_benchmark_batch(&mut self, models: Vec<String>) -> bool {
        let Some(first) = models.first().cloned() else { return false; };
        if models.iter().collect::<BTreeSet<_>>().len() != models.len() ||
            !self.begin_benchmark_profile(first) { return false; }
        let entries = models.into_iter().enumerate().map(|(index, model)| BenchmarkBatchEntry {
            model, state: if index == 0 { BenchmarkBatchState::Running } else { BenchmarkBatchState::Pending },
            error: None,
        }).collect();
        self.benchmark_batch = Some(BenchmarkBatch { active: true, current: 0, entries });
        true
    }

    pub(crate) fn request_benchmark_batch_stop(&mut self) -> bool {
        if self.closed || !self.benchmark_profile_running || self.benchmark_stop_requested ||
            !self.benchmark_batch.as_ref().is_some_and(|batch| batch.active) {
            return false;
        }
        // Saving is safe: finish saving the current model, but never start the next.
        self.benchmark_stop_requested = true;
        true
    }

    // Keep the exclusive benchmark reservation throughout the entire batch.
    // A normal model failure can advance; an unsafe cleanup failure cannot.
    pub(crate) fn advance_benchmark_batch(&mut self, result: Result<(), String>, cleanup_safe: bool) -> bool {
        let stopped = self.benchmark_stop_requested();
        let Some(batch) = self.benchmark_batch.as_mut().filter(|b| b.active) else { return false; };
        let current = &mut batch.entries[batch.current];
        current.state = if stopped { BenchmarkBatchState::Stopped }
            else if result.is_ok() { BenchmarkBatchState::Finished } else { BenchmarkBatchState::Failed };
        current.error = result.err();
        if current.state == BenchmarkBatchState::Finished { self.ai_model_actions.remove(&current.model); }
        let next = batch.current + 1;
        if !stopped && cleanup_safe && next < batch.entries.len() {
            batch.current = next;
            batch.entries[next].state = BenchmarkBatchState::Running;
            self.operation_model = Some(batch.entries[next].model.clone());
            self.model_error = None;
            self.benchmark_stage = Some(benchmark::Stage::Preparing);
            self.benchmark_trial = None;
            self.metrics_revision += 1;
            self.model_record_changed();
            return true;
        }
        for entry in &mut batch.entries[next..] { entry.state = BenchmarkBatchState::Skipped; }
        batch.active = false;
        self.finish_benchmark(Ok(()));
        false
    }

    pub fn request_benchmark_stop(&mut self, model: &str) -> bool {
        if self.closed || !self.benchmark_profile_running
            || self.operation_model.as_deref() != Some(model)
            || matches!(self.benchmark_stage, Some(benchmark::Stage::Saving))
        {
            return false;
        }
        self.benchmark_stop_requested = true;
        true
    }

    pub fn benchmark_stop_requested(&self) -> bool {
        self.benchmark_stop_requested || self.closed
    }

    pub(crate) fn benchmark_model(&self) -> Option<&str> {
        self.benchmark_running.then_some(self.operation_model.as_deref()).flatten()
    }

    pub fn begin_benchmark_pi_stage(&mut self) -> bool {
        if !self.benchmark_profile_running || self.benchmark_stop_requested() { return false; }
        self.benchmark_stage = Some(benchmark::Stage::CheckingPi);
        true
    }

    pub fn set_benchmark_stage(&mut self, stage: benchmark::Stage) {
        self.benchmark_stage = Some(stage);
    }

    pub fn set_benchmark_trial(&mut self,stage:benchmark::Stage,current:usize,total:usize,scenario:&str){
        self.benchmark_stage=Some(stage);self.benchmark_trial=Some((current,total,scenario.into()));
    }
    pub fn finish_benchmark(&mut self, result: Result<(), String>) {
        self.benchmark_running = false;
        self.benchmark_profile_running = false;
        self.benchmark_stop_requested = false;
        self.benchmark_stage = None;
        self.benchmark_trial=None;
        self.metrics_revision += 1;
        match result {
            Ok(()) => {
                if let Some(model) = self.operation_model.clone() {
                    self.record_model_action(model, None);
                }
                self.model_record_changed();
            }
            Err(error) => self.model_error = Some(error),
        }
    }

    pub fn model_record_changed(&mut self) {
        self.benchmark_revision += 1;
    }

    pub fn record_model_action(&mut self, model: String, ai_action: Option<AiAction>) {
        if let Some(action) = ai_action {
            self.ai_model_actions.insert(model, action);
        } else {
            self.ai_model_actions.remove(&model);
        }
    }

    pub fn sessions_changed(&mut self) {
        self.sessions_revision += 1;
    }

    pub fn commands_changed(&mut self) {
        self.commands_revision += 1;
    }

    pub fn mcp_servers_changed(&mut self) {
        self.mcp_servers_revision += 1;
    }

    pub fn skills_changed(&mut self) {
        self.skills_revision += 1;
    }

    pub fn projects_revision(&self) -> u64 {
        self.projects_revision
    }

    pub fn projects_changed(&mut self) {
        self.projects_revision += 1;
    }

    pub(crate) fn task_save_error(&self, id: u64) -> Option<&str> {
        self.task_save_errors.get(&id).map(String::as_str)
    }

    pub(crate) fn set_task_save_error(&mut self, id: u64, error: Option<String>) -> bool {
        if self.task_save_errors.get(&id) == error.as_ref() { return false; }
        match error {
            Some(error) => { self.task_save_errors.insert(id, error); }
            None => { self.task_save_errors.remove(&id); }
        }
        self.projects_changed();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{DelegationScope, RunPhase, Snapshot};

    #[test]
    fn chat_history_revisions_are_scoped_to_the_delegation() {
        let mut snapshot = Snapshot::new(None);
        let id = snapshot
            .begin_delegation("one", DelegationScope::Project {
                session_id: Some(1),
                work: true,
            })
            .unwrap();
        assert_eq!(snapshot.delegations[&id].history_revision, 0);
        assert!(snapshot.chat_history_changed(id));
        assert!(snapshot.chat_history_changed(id));
        assert_eq!(snapshot.delegations[&id].history_revision, 2);
        assert!(!snapshot.chat_history_changed(id + 1));
    }

    #[test]
    fn work_preview_is_scoped_bounded_and_removed_with_worker() {
        let mut snapshot = Snapshot::new(None);
        let scope = |session_id| DelegationScope::Queued {
            session_id, parallel: true, context_tokens: None, max_tasks: 2, max_models: 1,
        };
        let a = snapshot.begin_delegation("one", scope(1)).unwrap();
        let b = snapshot.begin_delegation("one", scope(2)).unwrap();
        snapshot.append_chat_text(a, &"я".repeat(15000));
        snapshot.append_chat_thinking(a, "draft", false);
        snapshot.append_chat_text(b, "other");
        snapshot.set_delegation_phase(a, RunPhase::Generating);
        snapshot.record_chat_tool_return(a, "read");
        snapshot.record_chat_tool_return(b, "write");
        let p = snapshot.project_work_preview(1).unwrap();
        assert_eq!(p.text.len(), 24000);
        assert!(p.truncated);
        assert_eq!(p.reasoning, "draft");
        assert_eq!(p.phase, RunPhase::Generating);
        assert_eq!(serde_json::to_value(&p.tools).unwrap(), serde_json::json!([{"name":"read","phase":"returned"}]));
        assert_eq!(serde_json::to_value(snapshot.project_work_preview(2).unwrap().tools).unwrap(), serde_json::json!([{"name":"write","phase":"returned"}]));
        assert_eq!(snapshot.project_work_preview(2).unwrap().text, "other");
        assert!(snapshot.project_work_preview(3).is_none());
        snapshot.clear_chat_text(a);
        assert!(snapshot.project_work_preview(1).unwrap().text.is_empty());
        snapshot.finish_delegation(a, true);
        assert!(snapshot.project_work_preview(1).is_none());
    }

    #[test]
    fn planned_context_participates_in_queue_model_limit() {
        let mut snapshot = Snapshot::new(None);
        let scope = |session_id, context_tokens| DelegationScope::Queued {
            session_id, parallel: true, context_tokens, max_tasks: 2, max_models: 1,
        };
        let first = snapshot.begin_delegation("one", scope(1, Some(32768))).unwrap();
        assert_eq!(snapshot.active_context_for_model("one"), Some(Some(32768)));
        assert!(!snapshot.can_begin_delegation("one", scope(2, Some(8192))));
        assert!(snapshot.can_begin_delegation("one", scope(2, Some(32768))));
        assert_eq!(snapshot.active_delegation_count(), 1);
        snapshot.finish_delegation(first, true);
        assert!(snapshot.can_begin_delegation("one", scope(2, Some(8192))));
    }

    #[test]
    fn dynamic_file_locks_and_parallel_limits() {
        let mut snapshot = Snapshot::new(None);
        let scoped = |session_id| DelegationScope::Queued {
            session_id, parallel: true, context_tokens: None, max_tasks: 2, max_models: 1,
        };
        let a = snapshot.begin_delegation("one", scoped(1)).unwrap();
        assert!(snapshot.begin_delegation("two", scoped(2)).is_none());
        let b = snapshot.begin_delegation("one", scoped(2)).unwrap();
        assert!(snapshot.begin_delegation("one", scoped(3)).is_none());
        let file = super::Path::new("src/café.rs");
        let alias = super::Path::new("src/CAFE\u{301}.rs");
        assert_eq!(snapshot.claim_file(a, file), Ok(true));
        assert_eq!(snapshot.claim_file(a, file), Ok(false));
        assert!(snapshot.claim_file(b, alias).unwrap_err().contains("FILE_LOCKED"));
        assert!(snapshot.claim_file(b, super::Path::new("src/other.rs")).is_ok());
        assert!(snapshot.begin_delegation("one", DelegationScope::Project {
            session_id: Some(10), work: true,
        }).is_none());
        snapshot.finish_delegation(a, true);
        assert_eq!(snapshot.claim_file(b, alias), Ok(true));
        snapshot.finish_delegation(b, true);
    }

    #[test]
    fn independent_project_chats_run_in_parallel_without_overlapping_one_session() {
        let mut snapshot = Snapshot::new(None);
        let chat = |id| DelegationScope::Project {
            session_id: Some(id),
            work: false,
        };
        let first = snapshot.begin_delegation("one", chat(10)).unwrap();
        assert!(snapshot.begin_delegation("two", chat(10)).is_none());
        assert!(
            snapshot
                .begin_delegation("two", DelegationScope::Project {
                    session_id: Some(11),
                    work: true,
                })
                .is_none()
        );
        let others: Vec<_> = (20..25)
            .map(|id| snapshot.begin_delegation("two", chat(id)).unwrap())
            .collect();
        assert!(!snapshot.stop_project_delegation(first, 20));
        assert!(snapshot.stop_project_delegation(first, 10));
        assert!(snapshot.delegation_stopping(first));
        assert!(!snapshot.delegation_stopping(others[0]));

        snapshot.finish_delegation(first, true);
        assert!(snapshot.busy());
        assert_eq!(snapshot.delegated_model.as_deref(), Some("two"));
        let resumed = snapshot.begin_delegation("one", chat(10)).unwrap();
        assert!(!snapshot.stop_project_delegation(first, 10));
        assert!(!snapshot.delegation_stopping(resumed));
        for id in others {
            snapshot.finish_delegation(id, false);
        }
        snapshot.finish_delegation(resumed, true);
        assert!(!snapshot.busy());
    }
}


#[cfg(test)]
mod benchmark_stop_tests {
    use super::*;

    #[test]
    fn only_the_active_profile_can_be_stopped_and_remains_busy_until_cleanup() {
        let mut snapshot = Snapshot::new(Some("model".into()));
        assert!(snapshot.begin_benchmark("model".into()));
        assert!(!snapshot.request_benchmark_stop("model"));
        snapshot.finish_benchmark(Ok(()));
        assert!(snapshot.begin_benchmark_profile("model".into()));
        assert!(!snapshot.request_benchmark_stop("other"));
        assert!(snapshot.request_benchmark_stop("model"));
        assert!(snapshot.benchmark_stop_requested());
        assert!(!snapshot.begin_benchmark_pi_stage());
        assert!(snapshot.busy());
        assert!(!snapshot.begin_benchmark_profile("model".into()));
        snapshot.set_benchmark_stage(benchmark::Stage::Saving);
        assert!(!snapshot.request_benchmark_stop("model"));
        snapshot.finish_benchmark(Ok(()));
        assert!(!snapshot.benchmark_stop_requested());
        assert!(!snapshot.busy());
    }
    #[test]
    fn batch_stays_exclusive_advances_after_failure_and_can_cancel_during_save() {
        let mut snapshot = Snapshot::new(Some("selected".into()));
        assert!(snapshot.begin_benchmark_batch(vec!["one".into(), "two".into(), "three".into()]));
        assert_eq!(snapshot.model(), Some("selected"));
        assert!(snapshot.busy());
        assert!(!snapshot.begin_benchmark_profile("other".into()));
        assert!(snapshot.advance_benchmark_batch(Err("model failed".into()), true));
        assert!(snapshot.busy());
        assert_eq!(snapshot.operation_model.as_deref(), Some("two"));
        assert_eq!(snapshot.benchmark_batch.as_ref().unwrap().entries[0].state, BenchmarkBatchState::Failed);
        snapshot.set_benchmark_stage(benchmark::Stage::Saving);
        assert!(snapshot.request_benchmark_batch_stop());
        assert!(!snapshot.advance_benchmark_batch(Ok(()), true));
        assert!(!snapshot.busy());
        let batch = snapshot.benchmark_batch().unwrap();
        assert!(!batch.active);
        assert_eq!(batch.entries[1].state, BenchmarkBatchState::Stopped);
        assert_eq!(batch.entries[2].state, BenchmarkBatchState::Skipped);
        assert!(!snapshot.request_benchmark_batch_stop());
    }

    #[test]
    fn batch_rejects_duplicates_and_stops_after_unsafe_cleanup() {
        let mut snapshot = Snapshot::new(None);
        assert!(!snapshot.begin_benchmark_batch(vec![]));
        assert!(!snapshot.begin_benchmark_batch(vec!["one".into(), "one".into()]));
        assert!(snapshot.begin_benchmark_batch(vec!["one".into(), "two".into()]));
        assert!(!snapshot.advance_benchmark_batch(Err("cleanup failed".into()), false));
        assert_eq!(snapshot.benchmark_batch().unwrap().entries[1].state, BenchmarkBatchState::Skipped);
        assert!(!snapshot.busy());
        assert!(snapshot.begin_benchmark_profile("one".into()));
        assert!(snapshot.benchmark_batch().is_none());
    }

    #[test]
    fn mixed_benchmark_preserves_interleaved_provider_order() {
        let mut snapshot = Snapshot::new(None);
        let names = vec!["local:a".into(), "rustingstrata::a".into(), "local:b".into()];
        assert!(snapshot.begin_benchmark_batch(names.clone()));
        assert_eq!(snapshot.benchmark_model(), Some("local:a"));
        assert!(snapshot.advance_benchmark_batch(Ok(()), true));
        assert_eq!(snapshot.benchmark_model(), Some("rustingstrata::a"));
        assert!(snapshot.advance_benchmark_batch(Err("Pi failed".into()), true));
        assert_eq!(snapshot.benchmark_model(), Some("local:b"));
        assert!(!snapshot.advance_benchmark_batch(Ok(()), true));
        let batch = snapshot.benchmark_batch().unwrap();
        assert_eq!(batch.entries.iter().map(|entry| entry.model.clone()).collect::<Vec<_>>(), names);
    }

    #[test]
    fn full_benchmark_stays_busy_during_pi_and_can_stop() {
        let mut snapshot = Snapshot::new(Some("model".into()));
        assert!(snapshot.begin_benchmark_profile("model".into()));
        snapshot.set_benchmark_stage(benchmark::Stage::Saving);
        assert!(snapshot.begin_benchmark_pi_stage());
        assert!(snapshot.busy());
        assert!(snapshot.request_benchmark_stop("model"));
        assert!(snapshot.busy());
        snapshot.finish_benchmark(Ok(()));
        assert!(!snapshot.busy());
    }
}

#[cfg(test)]
mod phase_tests {
    use super::*;
    #[test]
    fn admitted_chat_is_preparing_until_execution_reports_progress() {
        let mut state = Snapshot::new(None);
        let id = state.begin_delegation("model", DelegationScope::Project { session_id: Some(1), work: true }).unwrap();
        assert_eq!(serde_json::to_value(&state).unwrap()["delegations"][id.to_string()]["phase"], "preparing");
        assert!(state.set_delegation_phase(id, RunPhase::AwaitingFirstToken));
        assert!(!state.set_delegation_phase(id, RunPhase::AwaitingFirstToken));
        assert_eq!(serde_json::to_value(&state).unwrap()["delegations"][id.to_string()]["phase"], "awaiting_first_token");
        assert!(state.set_delegation_phase(id, RunPhase::Generating));
        state.set_context_selection(id, 8192, "measured", "fits");
        let json = serde_json::to_value(&state).unwrap();
        let run = &json["delegations"][id.to_string()];
        assert_eq!(run["phase_history"].as_array().unwrap().len(), 2);
        assert_eq!(run["phase_history"][0]["phase"], "preparing");
        assert!(run["phase_history"][0]["elapsed_ms"].is_u64());
        assert_eq!(run["phase_history"][1]["phase"], "awaiting_first_token");
        assert_eq!(run["context_selection"]["tokens"], 8192);
    }
}
