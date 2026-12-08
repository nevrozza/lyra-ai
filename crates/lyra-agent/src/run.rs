use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use serde::Serialize;

use crate::{benchmark, ollama::ModelAction};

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
    #[serde(skip)]
    next_delegation: u64,
    ai_model_actions: BTreeMap<String, AiAction>,
    pinned: Option<bool>,
    model_action: Option<ModelAction>,
    operation_model: Option<String>,
    model_error: Option<String>,
    generation: GenerationState,
    benchmark_running: bool,
    benchmark_profile_running: bool,
    benchmark_stop_requested: bool,
    benchmark_stage: Option<benchmark::Stage>,
    benchmark_trial: Option<(usize,usize,String)>,
    benchmark_batch: Option<BenchmarkBatch>,
    benchmark_revision: u64,
    metrics_revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum GenerationState {
    #[default]
    Idle,
    Active,
    CleanupRequired,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunPhase {
    Preparing,
    PreparingProvider,
    AwaitingProvider,
    AwaitingFirstToken,
    Generating,
    Finishing,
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
    #[serde(skip)]
    context_tokens: Option<u32>,
}

#[derive(Serialize)]
struct ContextSelection {
    tokens: u32,
    source: String,
    reason: String,
}

impl Snapshot {
    pub fn new(model: Option<String>) -> Self {
        Self {
            model,
            closed: false,
            delegated_model: None,
            delegations: BTreeMap::new(),
            next_delegation: 0,
            ai_model_actions: BTreeMap::new(),
            pinned: None,
            model_action: None,
            operation_model: None,
            model_error: None,
            generation: GenerationState::Idle,
            benchmark_running: false,
            benchmark_profile_running: false,
            benchmark_stop_requested: false,
            benchmark_stage: None,
            benchmark_trial: None,
            benchmark_batch: None,
            benchmark_revision: 0,
            metrics_revision: 0,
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
            || self.generation != GenerationState::Idle
    }

    /// Called only under the shared physical admission lock. Generation is
    /// not a text delegation and must not appear as a fake model/chat task.
    pub(crate) fn begin_generation(&mut self) -> bool {
        if self.busy() || self.active_delegation_count() != 0 { return false; }
        self.generation = GenerationState::Active;
        self.metrics_revision += 1;
        true
    }

    pub(crate) fn finish_generation(&mut self, cleanup_verified: bool) {
        if self.generation == GenerationState::Active {
            self.generation = if cleanup_verified { GenerationState::Idle } else { GenerationState::CleanupRequired };
            self.metrics_revision += 1;
        }
    }

    pub(crate) fn generation_cleanup_required(&self) -> bool {
        self.generation == GenerationState::CleanupRequired
    }

    /// The local owner may recover only after the managed process has stopped.
    pub(crate) fn recover_generation(&mut self) {
        if self.generation_cleanup_required() {
            self.generation = GenerationState::Idle;
            self.metrics_revision += 1;
        }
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

    /// Compute admits a single inference request; projects and tool execution
    /// are exclusively Client responsibilities.
    pub fn begin_delegation(&mut self, model: &str) -> Option<u64> {
        if self.busy() { return None; }
        self.next_delegation += 1;
        self.delegated_model = Some(model.to_owned());
        self.delegations.insert(self.next_delegation, Delegation {
            phase: RunPhase::Preparing,
            phase_history: Vec::new(),
            phase_started: Instant::now(),
            context_selection: None,
            model: model.to_owned(),
            context_tokens: None,
        });
        Some(self.next_delegation)
    }

    pub fn finish_delegation(&mut self, id: u64, succeeded: bool) {
        if let Some(active) = self.delegations.remove(&id) {
            self.delegated_model = None;
            if succeeded {
                self.record_model_action(active.model, Some(AiAction::Request));
            }
        }
        self.metrics_revision += 1;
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
                if self.operation_model == self.model && !matches!(action, ModelAction::Load | ModelAction::Calibrate) {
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
        assert!(snapshot.advance_benchmark_batch(Err("probe failed".into()), true));
        assert_eq!(snapshot.benchmark_model(), Some("local:b"));
        assert!(!snapshot.advance_benchmark_batch(Ok(()), true));
        let batch = snapshot.benchmark_batch().unwrap();
        assert_eq!(batch.entries.iter().map(|entry| entry.model.clone()).collect::<Vec<_>>(), names);
    }

    #[test]
    fn full_benchmark_stays_busy_during_native_context_and_can_stop() {
        let mut snapshot = Snapshot::new(Some("model".into()));
        assert!(snapshot.begin_benchmark_profile("model".into()));
        snapshot.set_benchmark_stage(benchmark::Stage::Saving);
        snapshot.set_benchmark_stage(benchmark::Stage::LongContext);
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
    fn admitted_inference_is_preparing_until_engine_reports_progress() {
        let mut state = Snapshot::new(None);
        let id = state.begin_delegation("model").unwrap();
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

#[cfg(test)]
mod inference_tests {
    use super::*;
    #[test]
    fn inference_reservation_is_exclusive_and_released_by_its_owner() {
        let mut state = Snapshot::new(None);
        let id = state.begin_delegation("a").unwrap();
        state.set_delegation_context_tokens(id, Some(8192));
        assert_eq!(state.active_context_for_model("a"), Some(Some(8192)));
        assert!(state.begin_delegation("b").is_none());
        assert!(!state.begin_benchmark_profile("b".into()));
        state.finish_delegation(id + 1, false);
        assert!(state.busy());
        state.finish_delegation(id, true);
        assert!(!state.busy());
        assert!(state.begin_delegation("b").is_some());
    }

    #[test]
    fn generation_excludes_text_actions_and_benchmarks_until_verified_cleanup() {
        let mut state = Snapshot::new(None);
        let id = state.begin_delegation("a").unwrap();
        assert!(!state.begin_generation());
        state.finish_delegation(id, true);
        assert!(state.begin_generation());
        assert!(state.busy());
        assert!(!state.begin_generation());
        assert!(state.begin_delegation("a").is_none());
        assert!(!state.begin_model_action("a".into(), ModelAction::Load));
        assert!(!state.begin_benchmark_profile("a".into()));
        state.recover_generation();
        assert!(state.busy());
        state.finish_generation(false);
        assert!(state.generation_cleanup_required());
        assert!(state.busy());
        assert!(state.begin_delegation("a").is_none());
        state.recover_generation();
        assert!(!state.busy());
        assert!(state.begin_generation());
        state.finish_generation(true);
        assert!(state.begin_delegation("a").is_some());
    }

    #[test]
    fn compute_events_contain_no_project_or_tool_state() {
        let mut state = Snapshot::new(None);
        let id = state.begin_delegation("a").unwrap();
        let event = serde_json::to_value(&state).unwrap();
        for field in ["projects_revision", "skills_revision", "commands_revision", "chat_context", "task_save_errors"] {
            assert!(event.get(field).is_none());
        }
        let inference = &event["delegations"][id.to_string()];
        for field in ["project_session_id", "live_tools", "live_text", "thinking", "history_revision"] {
            assert!(inference.get(field).is_none());
        }
    }
}
