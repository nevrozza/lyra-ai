//! Run evidence and outcome classification. Pi transport events do not
//! constitute acceptance of an assignment; keep confirmation and handoff separate.
use std::time::Instant;

use serde_json::{Value, json};
use crate::{benchmark::AgentUsage, ollama, server::{providers::PiProvider, sessions::Kind}};
use super::tool_stream;

fn input_window_exhausted(input: Option<u64>, output: Option<u64>, window: Option<u32>) -> bool {
    input.zip(window).is_some_and(|(input, window)| input.saturating_add(output.unwrap_or(0)) >= u64::from(window))
}

// Evidence records successful guarded operations, not the model's claims.
// It does not establish that the files satisfy the assignment.
const RECENT_MUTATION_LIMIT: usize = 32;

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
struct ConfirmedMutation {
    tool: String,
    path: String,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub(in crate::server) struct WorkProgress {
    generation_stop_reason: Option<String>,
    pub(super) confirmation_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) confirmation_summary: Option<String>,
    handoff_complete: bool,
    // Legacy persisted diagnostic; new runs never auto-continue.
    #[serde(default)]
    continuation_attempts: u8,
    confirmed_mutation_count: usize,
    recent_mutations: Vec<ConfirmedMutation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diagnostics: Option<PiDiagnostics>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
struct PiDiagnostics {
    context_selection: String,
    context_window: Option<u32>,
    last_input_tokens: Option<u64>,
    last_output_tokens: Option<u64>,
    observed_ollama_context_tokens: Option<u64>,
    provider_request_count: u64,
    last_provider_request: Option<Value>,
    elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_timings: Vec<tool_stream::Timing>,
}

impl Default for WorkProgress {
    fn default() -> Self {
        Self {
            generation_stop_reason: None,
            confirmation_status: "unconfirmed".into(),
            confirmation_summary: None,
            handoff_complete: false,
            continuation_attempts: 0,
            confirmed_mutation_count: 0,
            recent_mutations: Vec::new(),
            diagnostics: None,
        }
    }
}

impl WorkProgress {
    pub(super) fn invalidate_confirmation(&mut self) {
        self.confirmation_status = "unconfirmed".into();
        self.confirmation_summary = None;
    }

    pub(super) fn confirm(&mut self, request: &str) -> Result<(), String> {
        self.invalidate_confirmation();
        let value: Value = serde_json::from_str(request).map_err(|error| error.to_string())?;
        let status = value["status"].as_str()
            .filter(|status| matches!(*status, "completed" | "blocked"))
            .ok_or("Use status completed or blocked")?;
        let summary = value["summary"].as_str().map(str::trim)
            .filter(|summary| !summary.is_empty() && summary.chars().count() <= 2000)
            .ok_or("Provide a concrete outcome or blocker in summary (1–2000 characters)")?;
        self.confirmation_status = status.into();
        self.confirmation_summary = Some(summary.into());
        Ok(())
    }

    fn reported_blocker(&self) -> Option<&str> {
        if self.confirmation_status == "blocked" {
            self.confirmation_summary.as_deref()
        } else {
            None
        }
    }

    pub(super) fn record_guarded_success(&mut self, request: &str) {
        let Ok(request) = serde_json::from_str::<Value>(request) else { return };
        let (Some(tool), Some(path)) = (request["tool"].as_str(), request["path"].as_str()) else { return };
        if !matches!(tool, "mkdir" | "write" | "edit" | "copy_skill_resource") { return; }
        self.confirmed_mutation_count = self.confirmed_mutation_count.saturating_add(1);
        if self.recent_mutations.len() == RECENT_MUTATION_LIMIT {
            self.recent_mutations.remove(0);
        }
        self.recent_mutations.push(ConfirmedMutation { tool: tool.into(), path: path.into() });
    }

    fn finish(&mut self, reason: Option<String>, handoff_complete: bool) {
        self.generation_stop_reason = reason;
        self.handoff_complete = handoff_complete;
    }

    pub(in crate::server) fn compact_diagnostics(&self) -> Value {
        json!({
            "confirmation":self.confirmation_status,
            "handoff_complete":self.handoff_complete,
            "confirmed_mutations":self.confirmed_mutation_count,
            "recent_mutations":self.recent_mutations.iter().rev().take(6).map(|mutation|json!({"tool":mutation.tool,"path":&mutation.path[..mutation.path.floor_char_boundary(240)]})).collect::<Vec<_>>(),
            "context":self.diagnostics.as_ref().map(|d|json!({"window":d.context_window,"observed":d.observed_ollama_context_tokens,"last_input":d.last_input_tokens,"last_output":d.last_output_tokens,"elapsed_ms":d.elapsed_ms,"requests":d.provider_request_count})),
        })
    }

    pub(in crate::server) fn recovery_note(&self) -> String {
        let mut note = format!(
            "\n\nWork evidence: generation stop={}, worker confirmation={}, final handoff={}, successful guarded mutations={}.",
            self.generation_stop_reason.as_deref().unwrap_or("unknown"), self.confirmation_status,
            if self.handoff_complete { "received" } else { "incomplete" },
            self.confirmed_mutation_count,
        );
        if let Some(diagnostics) = &self.diagnostics {
            note.push_str(&format!("\nPi diagnostics: {}", serde_json::to_string(diagnostics).unwrap_or_default()));
        }
        let recent = self.recent_mutations.len().min(8);
        if recent > 0 {
            note.push_str("\nMost recent confirmed operations (not proof of task completion):");
            for mutation in &self.recent_mutations[self.recent_mutations.len() - recent..] {
                note.push_str(&format!("\n- {} {}", mutation.tool, mutation.path));
            }
        }
        note
    }
}

pub(in crate::server) struct Reply {
    pub(in crate::server) text: String,
    pub(in crate::server) stop_reason: Option<String>,
    pub(in crate::server) truncated: bool,
    pub(in crate::server) error: Option<String>,
    pub(in crate::server) context_overflow: bool,
    pub(in crate::server) work_progress: Option<WorkProgress>,
    pub(super) successful_file_tools: [bool; 3],
    pub(in crate::server) agent_usage: AgentUsage,
    pub(in crate::server) observed_context_tokens: Option<u64>,
}

pub(super) struct State {
    answer: String,
    text_deltas: String,
    stop_reason: Option<String>,
    pub(super) last_error: Option<String>,
    pub(super) work_progress: WorkProgress,
    successful_file_tools: [bool; 3],
    agent_usage: AgentUsage,
    diagnostic: PiDiagnostics,
    started: Instant,
}

pub(super) struct Classified {
    truncated: bool,
    context_overflow: bool,
    generation_stop_reason: Option<String>,
    handoff_complete: bool,
}

impl State {
    pub(super) fn new(context_selection: String, context_window: Option<u32>) -> Self {
        Self {
            answer: String::new(),
            text_deltas: String::new(),
            stop_reason: None,
            last_error: None,
            work_progress: WorkProgress::default(),
            successful_file_tools: [false; 3],
            agent_usage: AgentUsage { code_mode_errors: Some(0), nested_tool_errors: Some(0), ..Default::default() },
            diagnostic: PiDiagnostics { context_selection, context_window, ..Default::default() },
            started: Instant::now(),
        }
    }

    pub(super) fn provider_request(&mut self, value: Value) {
        self.diagnostic.provider_request_count = self.diagnostic.provider_request_count.saturating_add(1);
        self.diagnostic.last_provider_request = Some(value);
    }

    pub(super) fn tool_timing(&mut self, timing: tool_stream::Timing) {
        if self.diagnostic.tool_timings.len() == 64 { self.diagnostic.tool_timings.remove(0); }
        self.diagnostic.tool_timings.push(timing);
    }

    pub(super) fn tool_started(&mut self, event: &Value, track_confirmation: bool) {
        if event["parentToolCallId"].as_str().is_some() {
            self.agent_usage.nested_calls += 1;
        } else {
            self.agent_usage.direct_calls += 1;
        }
        if event["toolName"] == "codemode" { self.agent_usage.code_mode_calls += 1; }
        // A previous report no longer describes the final state after more tools.
        if track_confirmation { self.work_progress.invalidate_confirmation(); }
    }

    pub(super) fn tool_finished(&mut self, event: &Value, benchmark: bool) -> &'static str {
        let name = event["toolName"].as_str().unwrap_or("tool");
        let failed = event["isError"] == true;
        if failed {
            self.agent_usage.tool_errors += 1;
            if name == "codemode" { *self.agent_usage.code_mode_errors.get_or_insert(0) += 1; }
            if event["parentToolCallId"].as_str().is_some() {
                *self.agent_usage.nested_tool_errors.get_or_insert(0) += 1;
            }
        } else {
            if benchmark && name == "finish_task"
                && let Some(details) = event["result"]["details"].as_object()
            {
                let _ = self.work_progress.confirm(&serde_json::to_string(details).unwrap_or_default());
            }
            if name.starts_with("mcp__") && event["result"]["isError"] != true {
                self.agent_usage.successful_mcp_calls += 1;
            }
            if let Some(index) = ["read", "write", "edit"].iter().position(|tool| *tool == name) {
                self.successful_file_tools[index] = true;
            }
        }
        if failed { "error" } else { "ok" }
    }

    pub(super) fn start_message(&mut self) { self.text_deltas.clear(); }

    pub(super) fn text_delta(&mut self, delta: &str) { self.text_deltas.push_str(delta); }

    pub(super) fn message_end(&mut self, message: &Value, log: impl Fn(Kind, &str, &str, Option<&'static str>)) {
        let reason = message["stopReason"].as_str();
        self.stop_reason = reason.map(str::to_owned);
        let usage = &message["usage"];
        let input = usage["input"].as_u64().map(|input| input
            .saturating_add(usage["cacheRead"].as_u64().unwrap_or_default())
            .saturating_add(usage["cacheWrite"].as_u64().unwrap_or_default()));
        let output = usage["output"].as_u64();
        self.agent_usage.generation(input, output);
        self.agent_usage.last_stop_reason = self.stop_reason.clone();
        self.agent_usage.thinking_chars = self.agent_usage.thinking_chars.saturating_add(
            message["content"].as_array().into_iter().flatten()
                .filter(|block| block["type"] == "thinking")
                .filter_map(|block| block["thinking"].as_str())
                .map(|s| s.chars().count() as u64).sum::<u64>());
        self.diagnostic.last_input_tokens = input;
        self.diagnostic.last_output_tokens = output;
        log(Kind::Pi, "Provider generation", &json!({
            "input_tokens": input, "output_tokens": output, "stop_reason": reason,
            "context_window": self.diagnostic.context_window,
            "elapsed_ms": self.started.elapsed().as_millis()
        }).to_string(), None);
        self.last_error = match reason {
            Some("error" | "aborted") => Some(message["errorMessage"].as_str().unwrap_or("Pi interrupted the reply").to_owned()),
            _ => None,
        };
        let text = message["content"].as_array().into_iter().flatten()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>().join("\n");
        self.answer = if text.is_empty() { std::mem::take(&mut self.text_deltas) } else { text };
        if !self.answer.trim().is_empty() {
            log(Kind::Answer, "Pi", &self.answer, (reason == Some("length")).then_some("partial"));
        }
    }

    // Classify once, using observed evidence and the original generation reason.
    // The conflict lookup stays lazy: do not reinterpret a failed/partial run.
    pub(super) fn classify(&mut self, work_mode: bool, conflicts: impl FnOnce() -> Option<String>,
        log: impl Fn(Kind, &str, &str, Option<&'static str>)) -> Classified {
        let truncated = matches!(self.stop_reason.as_deref(), Some("length" | "aborted" | "toolUse" | "deferred"));
        let generation_stop_reason = self.stop_reason.clone();
        let context_overflow = self.stop_reason.as_deref() == Some("length")
            && input_window_exhausted(self.diagnostic.last_input_tokens, self.diagnostic.last_output_tokens, self.diagnostic.context_window);
        if self.last_error.is_none()
            && !matches!(self.stop_reason.as_deref(), Some("aborted" | "length"))
            && let Some(conflicts) = conflicts()
        {
            self.stop_reason = Some("file_conflict".into());
            self.last_error = Some(format!("{conflicts}\n\nWorker's final answer:\n{}", self.answer));
            log(Kind::Pi, "File conflict", &conflicts, Some("error"));
        }
        if work_mode && self.last_error.is_none() && self.stop_reason.as_deref() == Some("stop")
            && let Some(summary) = self.work_progress.reported_blocker()
        {
            self.stop_reason = Some("task_blocked".into());
            self.last_error = Some(format!("Task blocked: {summary}\n\nWorker's final answer:\n{}", self.answer));
        }
        if work_mode && self.last_error.is_none() && self.stop_reason.as_deref() == Some("length") {
            self.last_error = Some(format!("Pi stopped at its provider generation/context limit.\n\nWorker's last answer:\n{}", self.answer));
        }
        if self.last_error.is_none() {
            if self.answer.trim().is_empty() {
                self.last_error = Some(if self.stop_reason.as_deref() == Some("length") {
                    "Pi reached its generation limit before returning text".into()
                } else { "Pi returned no text".into() });
            } else {
                log(Kind::Pi, "Pi", if truncated { "Частичный ответ" } else { "" }, Some("ok"));
            }
        }
        let handoff_complete = self.last_error.is_none() && self.stop_reason.as_deref() == Some("stop")
            && !truncated && !self.answer.trim().is_empty();
        Classified { truncated, context_overflow, generation_stop_reason, handoff_complete }
    }

    pub(super) async fn finish(mut self, classified: Classified, keep_progress: bool, ollama_backend: Option<&str>,
        benchmark_provider: Option<&PiProvider>, log: impl Fn(Kind, &str, &str, Option<&'static str>)) -> Reply {
        self.diagnostic.elapsed_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some(backend) = ollama_backend {
            let backend = backend.to_owned();
            self.diagnostic.observed_ollama_context_tokens = tokio::task::spawn_blocking(move || {
                ollama::running_models()?.into_iter().find(|entry| ollama::same_model(&entry.name, &backend))?.context_length
            }).await.ok().flatten();
        }
        log(Kind::Pi, "Run diagnostics", &serde_json::to_string(&self.diagnostic).unwrap_or_default(), None);
        let observed_context_tokens = if let Some(provider) = benchmark_provider {
            let provider = provider.clone();
            tokio::task::spawn_blocking(move || provider.observed_context()).await.ok().flatten()
        } else { self.diagnostic.observed_ollama_context_tokens };
        self.work_progress.diagnostics = Some(self.diagnostic);
        self.work_progress.finish(classified.generation_stop_reason, classified.handoff_complete);
        Reply {
            context_overflow: classified.context_overflow,
            work_progress: keep_progress.then_some(self.work_progress),
            text: self.answer,
            stop_reason: self.stop_reason,
            truncated: classified.truncated,
            error: self.last_error,
            successful_file_tools: self.successful_file_tools,
            agent_usage: self.agent_usage,
            observed_context_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_exhaustion_is_still_detected() {
        assert!(input_window_exhausted(Some(4096), None, Some(4096)));
        assert!(input_window_exhausted(Some(8000), Some(8384), Some(16384)));
        assert!(!input_window_exhausted(Some(3000), Some(1000), Some(4096)));
        assert!(!input_window_exhausted(None, Some(4096), Some(4096)));
    }

    #[test]
    fn work_evidence_keeps_successful_mutations_separate_from_handoff() {
        let mut progress = WorkProgress::default();
        progress.record_guarded_success(r#"{"tool":"read","path":"a.txt"}"#);
        progress.record_guarded_success(r#"{"tool":"mkdir","path":"site"}"#);
        progress.record_guarded_success(r#"{"tool":"write","path":"site/index.html","content":"not retained"}"#);
        progress.finish(Some("length".into()), false);
        assert_eq!(progress.confirmed_mutation_count, 2);
        assert_eq!(progress.recent_mutations[1].path, "site/index.html");
        assert_eq!(progress.confirmation_status, "unconfirmed");
        assert!(!progress.handoff_complete);
        assert!(!serde_json::to_string(&progress).unwrap().contains("not retained"));
        for _ in 0..40 { progress.record_guarded_success(r#"{"tool":"edit","path":"site/index.html"}"#); }
        assert_eq!(progress.confirmed_mutation_count, 42);
        assert_eq!(progress.recent_mutations.len(), RECENT_MUTATION_LIMIT);
    }

    #[test]
    fn finish_task_records_outcome_without_continuation() {
        let mut progress = WorkProgress::default();
        assert!(progress.confirm(r#"{"status":"completed","summary":" "}"#).is_err());
        assert!(progress.confirm(r#"{"status":"invalid","summary":"done"}"#).is_err());
        progress.confirm(r#"{"status":"completed","summary":"Wrote file and ran tests"}"#).unwrap();
        progress.finish(Some("stop".into()), true);
        assert_eq!(progress.confirmation_status, "completed");
        assert_eq!(progress.confirmation_summary.as_deref(), Some("Wrote file and ran tests"));
        assert_eq!(progress.continuation_attempts, 0);
        assert!(progress.reported_blocker().is_none());
        progress.invalidate_confirmation();
        assert_eq!(progress.confirmation_status, "unconfirmed");
        assert!(progress.confirmation_summary.is_none());
        progress.confirm(r#"{"status":"blocked","summary":"Missing dependency"}"#).unwrap();
        assert_eq!(progress.reported_blocker(), Some("Missing dependency"));
        assert_eq!(progress.continuation_attempts, 0);
    }

    #[test]
    fn ordinary_handoff_is_not_a_completion_confirmation() {
        let mut progress = WorkProgress::default();
        progress.finish(Some("stop".into()), true);
        assert!(progress.handoff_complete);
        assert_eq!(progress.confirmation_status, "unconfirmed");
        assert_eq!(progress.continuation_attempts, 0);
    }
}
