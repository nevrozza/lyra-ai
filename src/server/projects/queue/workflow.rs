use std::{
    collections::VecDeque,
};

use serde::{Deserialize, Serialize};
use crate::server::delegation_quality as quality;

use super::{
    App, Job, JobResult, MessageOrigin, Prompt, Result, Status, invalid,
};
use crate::{
    server::{ai_settings::{AI_SETTINGS, RoutingMode}, context_policy, model_inspection, pi::Role, providers::{Provider, resolve_model}},
};

const MAX_REVIEWS: u8 = 3;
const FIX_INSTRUCTIONS_LIMIT: usize = 2_000;
const REVIEW_SCOPE_LIMIT: usize = 32_000;
const LAUNCH_SCOPE_LIMIT: usize = 4_000;

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Config {
    review: Step,
    launch: Option<Step>,
    max_fixes: Option<usize>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Step {
    model: String,
    prompt: String,
}

impl Config {
    pub(super) fn for_dashboard(model: String, prompt: &str) -> Self {
        Self {
            review: Step {
                model,
                prompt: prompt[..prompt.floor_char_boundary(REVIEW_SCOPE_LIMIT)].to_owned(),
            },
            launch: None,
            max_fixes: None,
        }
    }

    pub(super) fn validate(&mut self, installed: &[String], independent_of: Option<&str>) -> Result<()> {
        for model in [
            Some(&mut self.review.model),
            self.launch.as_mut().map(|launch| &mut launch.model),
        ]
        .into_iter()
        .flatten()
        {
            *model = resolve_model(installed, model).map_err(invalid)?;
        }
        if independent_of == Some(self.review.model.as_str()) {
            return Err(invalid("Independent review must use a different model from the implementation"));
        }
        if self.review.prompt.trim().is_empty() || self.review.prompt.len() > REVIEW_SCOPE_LIMIT {
            return Err(invalid("Укажите ТЗ проверки до 32000 байт."));
        }
        if self.launch.as_ref().is_some_and(|step|
            step.prompt.trim().is_empty() || step.prompt.len() > LAUNCH_SCOPE_LIMIT)
        {
            return Err(invalid("Укажите цель проверки запуска до 4000 байт."));
        }
        if self.max_fixes.is_some_and(|limit| limit > 8) {
            return Err(invalid("max_fixes должен быть от 0 до 8."));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Candidate {
    pub(super) model: String,
    pi_checked: bool,
    memory: serde_json::Value,
    routing_cost: serde_json::Value,
}

#[cfg(test)]
pub(super) fn test_candidate(model: &str) -> Candidate {
    Candidate {
        model: model.into(),
        pi_checked: true,
        memory: serde_json::Value::Null,
        routing_cost:serde_json::Value::Null,
    }
}

fn eligible_fix_model(model: &str, reviewer: &str, mode: RoutingMode, independent: bool) -> bool {
    mode.allows_model(model) && (!independent || model != reviewer)
}

pub(super) fn candidates(
    app: &App,
    reviewer: &str,
    metrics: &crate::telemetry::Metrics,
    mode: RoutingMode,
    independent: bool,
) -> Vec<Candidate> {
    let eligible = |model: &str| eligible_fix_model(model, reviewer, mode, independent);
    let mut candidates: Vec<_> = metrics
        .installed_models()
        .unwrap_or_default()
        .iter()
        .filter(|model| eligible(model))
        .filter_map(|model| {
            let record = app.benchmarks.get(model).ok()?;
            let pi_check = record.pi_check;
            if pi_check == Some(false) {
                return None;
            }
            let estimate = crate::context::estimate(model).unwrap_or_default();
            let advertised = estimate.supports_agent_tools();
            if advertised == Some(false)
                || (advertised.is_none() && pi_check.is_none() && model != reviewer)
            {
                return None;
            }
            let resident = metrics
                .models
                .as_ref()
                .and_then(|models| models.iter().find(|entry| entry.name == *model));
            let memory = context_policy::memory_estimate(app, metrics, model, &record, &estimate, resident, None, 0);
            Some(Candidate {
                model: model.clone(),
                pi_checked: pi_check == Some(true),
                routing_cost:model_inspection::ollama_routing_cost(&record,metrics,model,memory["context_tokens"].as_u64(),None),
                memory: serde_json::json!({
                    "weights_bytes": memory["weights_bytes"],
                    "context_tokens": memory["context_tokens"],
                    "kv_included": memory["kv_included"],
                    "estimated_required_bytes": memory["total_bytes_excluding_unknown_kv"],
                    "available_vram_bytes": memory["best_gpu_vram_available_bytes"],
                    "estimated_ram_shortfall_bytes": memory["ram_shortfall_bytes"]
                }),
            })
        })
        .collect();
    if mode.allows(Provider::RustingStrata)
        && let Ok(models) = Provider::RustingStrata.catalog(app)
    {
        for model in models.into_iter().filter(|model| eligible(model)) {
            let Ok(record) = app.strata_benchmarks.get(&model) else { continue; };
            if record.tools_unsupported() || record.pi_check == Some(false) || (record.pi_check.is_none() && model != reviewer) {
                continue;
            }
            let Ok(manual) = Provider::RustingStrata.context_preference(app, &model, None) else { continue; };
            let context = manual.or_else(|| app.strata_models.auto_context(app, &model, &metrics.gpus).tokens);
            if context.is_none() { continue; }
            let routing_cost=model_inspection::rs_routing_cost(app,&record,metrics,&model,context.map(u64::from));
            candidates.push(Candidate {
                model,
                pi_checked: record.pi_check == Some(true),
                routing_cost,
                memory: serde_json::json!({ "context_tokens": context, "estimated_required_bytes": null }),
            });
        }
    }
    candidates
}

pub(super) fn add_candidates(
    prompt: &mut String,
    candidates: &[Candidate],
    metrics: &crate::telemetry::Metrics,
    reviewer: &str,
    intelligence: &crate::server::ai_settings::ProjectModels,
) {
    use std::fmt::Write;
    let models = serde_json::to_string(candidates).expect("serialize model shortlist");
    let levels = serde_json::to_string(intelligence).expect("serialize intelligence levels");
    let _ = write!(prompt, "\nConfigured model intelligence (low/medium/high): {levels}.\n");
    let system = serde_json::json!({
        "cpu_percent": metrics.cpu_percent,
        "ram": metrics.ram,
        "gpus": metrics.gpus,
        "reviewer_resident": metrics.models.as_ref().into_iter().flatten()
            .filter(|model| model.name == reviewer).collect::<Vec<_>>(),
    });
    let _ = write!(
        prompt,
        "\n\nLyra can run up to {} independent fixes with up to {} distinct models at once. Reuse one model for independent fixes when equally suitable. Use routing_cost as evidence of actual resident context and fixed cold-load cost; do not treat 4K reference rates as Pi task timings. When the evidence is absent, do not invent a switching cost. Correctness, configured role and available memory come first.\nLocal hardware snapshot before starting this review (bytes, null means unknown): {system}\nUse inspect_review_resources for current headroom before deciding to overlap a build with diff review. Treat unknown estimates conservatively. Lyra may unload this reviewer before loading a different successor.\nInstalled models eligible for a fix (weights are estimates):\n{models}",
        AI_SETTINGS.parallel_project_tasks, AI_SETTINGS.parallel_project_models,
    );
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Implementation,
    Review,
    #[serde(rename = "fix")]
    LegacyFix,
    BatchFix,
    Launch,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Workflow {
    root_id: u64,
    stage: Stage,
    fixes: usize,
    #[serde(default = "first_round")]
    round: u8,
    // Only old persisted sequential workflows use this queue.
    #[serde(default, rename = "pending_fixes", skip_serializing_if = "VecDeque::is_empty")]
    legacy_pending_fixes: VecDeque<Finding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    config: Option<Config>,
}

fn first_round() -> u8 {
    1
}

// Ignore legacy reservation metadata in persisted pending findings.
#[derive(Clone, Deserialize, Serialize)]
struct Finding {
    location: String,
    issue: String,
    // Existing review jobs and persisted findings can predate detailed briefs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    check: String,
    model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: Vec<usize>,
}

pub(super) struct NextStep {
    pub(super) name: String,
    pub(super) job: Job,
    // Zero-based indices of previous steps in this group. The store assigns session IDs.
    pub(super) after: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Review {
    Pass { summary: String },
    Fixes { findings: VecDeque<Finding> },
    Blocked { reason: String },
}

impl Workflow {
    pub(super) fn new(root_id: u64, config: Config) -> Self {
        Self {
            root_id,
            stage: Stage::Implementation,
            fixes: 0,
            round: first_round(),
            legacy_pending_fixes: VecDeque::new(),
            config: Some(config),
        }
    }

    pub(super) fn root_id(&self) -> u64 {
        self.root_id
    }

    pub(super) fn is_follow_up(&self) -> bool {
        self.stage != Stage::Implementation
    }

    pub(super) fn is_review(&self) -> bool {
        self.stage == Stage::Review
    }

    // A final or budget-exhausted review still has to verify the result, but
    // cannot schedule another fix. Avoid inspecting every installed model.
    pub(super) fn remaining_fix_slots(&self) -> usize {
        if self.stage != Stage::Review || self.round >= MAX_REVIEWS { return 0; }
        self.config.as_ref().map_or(0, |config|
            config.max_fixes.map_or(16, |limit| limit.saturating_sub(self.fixes)).min(16))
    }

    pub(super) fn quality_stage(&self) -> quality::Stage {
        match self.stage {
            Stage::Implementation=>quality::Stage::Root,
            Stage::Review=>quality::Stage::Review,
            Stage::LegacyFix|Stage::BatchFix=>quality::Stage::Fix,
            Stage::Launch=>quality::Stage::Launch,
        }
    }

    pub(super) fn quality_verdict(&self,result:&JobResult)->Option<quality::Verdict>{
        if result.truncated || !matches!(self.stage,Stage::Review|Stage::Launch){return None;}
        match read_result(&result.text).ok()? {
            Review::Pass{summary} if short(&summary,360)=>Some(quality::Verdict::Accepted),
            Review::Fixes{findings} if self.stage==Stage::Review&&!findings.is_empty()&&findings.len()<=16
                && findings.iter().all(|f|short(&f.location,160)&&short(&f.issue,360)&&short(&f.check,240))=>Some(quality::Verdict::NeedsChanges),
            // Blocked or malformed review is not an evaluation of the implementation.
            _=>None,
        }
    }

    pub(super) fn role(&self, requested: Role) -> Option<Role> {
        match self.stage {
            Stage::Implementation => Some(requested),
            Stage::LegacyFix | Stage::BatchFix => Some(Role::Fix),
            Stage::Review => Some(Role::Review),
            Stage::Launch => None,
        }
    }

    pub(super) fn omit_config(&mut self) {
        self.config = None;
        self.legacy_pending_fixes.clear();
    }

    pub(super) fn advance(
        &self,
        result: &JobResult,
        candidates: &[Candidate],
    ) -> std::result::Result<Vec<NextStep>, String> {
        let config = self
            .config
            .as_ref()
            .ok_or("Настройки цепочки не найдены.")?;
        if result.truncated {
            return Err("Ответ модели оборвался. Автоматическая цепочка остановлена.".into());
        }
        let mut follow_up = self.clone();
        let next = match self.stage {
            Stage::Implementation => follow_up.review_step(&config.review),
            Stage::LegacyFix => {
                if let Some(fix) = follow_up.next_legacy_fix() {
                    return Ok(vec![fix]);
                }
                follow_up.round += 1;
                follow_up.review_step(&config.review)
            }
            Stage::BatchFix => {
                return match read_result(&result.text)? {
                    Review::Pass { summary } if short(&summary, 360) => Ok(Vec::new()),
                    Review::Blocked { reason } if short(&reason, 360) => {
                        Err(format!("Локальный фикс заблокирован: {reason}"))
                    }
                    _ => Err("Локальная модель вернула результат вне формата фикса.".into()),
                };
            }
            Stage::Review | Stage::Launch => match read_result(&result.text)? {
                Review::Pass { summary } if short(&summary, 360) => {
                    if self.stage == Stage::Launch {
                        return Ok(Vec::new());
                    }
                    let Some(launch) = &config.launch else {
                        return Ok(Vec::new());
                    };
                    self.step(
                        Stage::Launch,
                        "Запуск после локальной проверки".into(),
                        &launch.model,
                        launch_prompt(&launch.prompt),
                    )
                }
                Review::Fixes { findings }
                    if self.stage == Stage::Review && !findings.is_empty() =>
                {
                    if self.round >= MAX_REVIEWS {
                        return Err("После третьей проверки остались замечания. Они сохранены в чате проверки.".into());
                    }
                    if findings.len() > 16
                        || config
                            .max_fixes
                            .is_some_and(|limit| self.fixes + findings.len() > limit)
                    {
                        return Err(
                            "Список замечаний превышает оставшийся лимит локальных фиксов.".into(),
                        );
                    }
                    if candidates.is_empty() {
                        return Err("Нет доступной модели для автоматического исправления. Замечания сохранены в чате проверки.".into());
                    }
                    for finding in &findings {
                        if !short(&finding.location, 160)
                            || !short(&finding.issue, 360)
                            || !short(&finding.check, 240)
                        {
                            return Err("В списке фиксов есть замечание без короткого места, описания или критерия проверки.".into());
                        }
                        if finding.instructions.as_ref().is_some_and(|instructions|
                            instructions.trim().is_empty() || instructions.len() > FIX_INSTRUCTIONS_LIMIT)
                        {
                            return Err("ТЗ локального фикса должно содержать от 1 до 2000 байт.".into());
                        }
                        if !candidates
                            .iter()
                            .any(|candidate| candidate.model == finding.model)
                        {
                            return Err(format!(
                                "Модель для фикса недоступна или не поддерживает Pi: {}",
                                finding.model
                            ));
                        }
                    }
                    return follow_up.fix_batch(&config.review, findings);
                }
                Review::Blocked { reason } if short(&reason, 360) => {
                    return Err(format!("Локальный этап заблокирован: {reason}"));
                }
                _ => return Err("Локальная модель вернула результат вне формата проверки.".into()),
            },
        };
        Ok(vec![next])
    }

    fn fix_batch(
        &mut self,
        review: &Step,
        findings: VecDeque<Finding>,
    ) -> std::result::Result<Vec<NextStep>, String> {
        let mut steps = Vec::with_capacity(findings.len() + 1);
        for (index, finding) in findings.into_iter().enumerate() {
            let mut after = Vec::new();
            for position in &finding.after {
                if !(1..=index).contains(position) {
                    return Err(
                        "Зависимость фикса должна ссылаться на более раннее замечание.".into(),
                    );
                }
                after.push(position - 1);
            }
            after.sort_unstable();
            after.dedup();
            let mut step = self.fix_step(&finding, Stage::BatchFix);
            step.job.parallel = true;
            step.after = after;
            steps.push(step);
        }
        self.round += 1;
        let mut review = self.review_step(review);
        review.after = (0..steps.len()).collect();
        steps.push(review);
        Ok(steps)
    }

    fn review_step(&self, review: &Step) -> NextStep {
        let name = if self.round == 1 {
            "Локальная проверка 1".into()
        } else {
            format!("Проверка {} после локальных фиксов", self.round)
        };
        self.step(
            Stage::Review,
            name,
            &review.model,
            review_prompt(&review.prompt, self.round),
        )
    }

    fn next_legacy_fix(&mut self) -> Option<NextStep> {
        let finding = self.legacy_pending_fixes.pop_front()?;
        Some(self.fix_step(&finding, Stage::LegacyFix))
    }

    fn fix_step(&mut self, finding: &Finding, stage: Stage) -> NextStep {
        self.fixes += 1;
        let mut prompt = format!(
            "Apply the coherent correction described below, including all related issues explicitly in scope. Verify the evidence against current files and relevant predecessor handoffs before editing. Read the affected code, immediate callers and tests. Preserve other behavior, interfaces and concurrent contributions. Do not bypass guarded file tools.\n\n## Goal and evidence\nLocation: {}\nProblem: {}\n\n## Technical assignment\n{}\n\n## Acceptance and verification\n{}\nRun the focused check if available; report its actual outcome, changed paths and any blockers. If the proposed fix no longer applies, verify whether the issue is already resolved; do not invent a new defect or broaden the task.",
            finding.location, finding.issue,
            finding.instructions.as_deref().unwrap_or("Legacy finding without a separate correction plan: inspect the specified location and use the issue and acceptance check to make the smallest verified correction. Report missing decisions rather than guessing."),
            finding.check,
        );
        if stage == Stage::BatchFix {
            prompt.push_str(r#"

Return one JSON verdict. Use {"status":"pass","summary":"change made or confirmed already fixed"} or {"status":"blocked","reason":"why the fix could not be completed"}. Keep the summary or reason on one line, up to 360 characters."#);
        }
        self.step(
            stage,
            format!("Локальный фикс {}", self.fixes),
            &finding.model,
            prompt,
        )
    }

    fn step(&self, stage: Stage, name: String, model: &str, prompt: String) -> NextStep {
        NextStep {
            name,
            job: Job {
                model: model.to_owned(),
                model_reason: Some(match stage { Stage::Review=>"Review model specified by workflow configuration",Stage::LegacyFix|Stage::BatchFix=>"Correction model proposed by reviewer",Stage::Launch=>"Startup verification model configured by orchestrator",Stage::Implementation=>"Configured implementation model" }.into()),
                quality:None,
                dispatch: None,
                diagnostics: None,
                parallel: false,
                role: None,
                chat_session_id: None,
                origin: MessageOrigin::Lyra,
                status: Status::Queued,
                batch_id: None,
                batch_revision: None,
                input: Some(Prompt {
                    prompt,
                    skills: None,
                    context_tokens: None,
                    retry_prompt: None,
                }),
                result: None,
                workflow: Some(Self {
                    stage,
                    ..self.clone()
                }),
                key: None,
                after: Vec::new(),
                external: false,
                artifacts: Vec::new(),
            },
            after: Vec::new(),
        }
    }
}

fn short(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.contains(['\n', '\r'])
}

fn read_result(text: &str) -> std::result::Result<Review, String> {
    // run_pi prefixes saved results with the model name.
    let answer = text
        .split_once('\n')
        .map_or(text, |(_, answer)| answer)
        .trim();
    let json = answer
        .strip_prefix("```json\n")
        .or_else(|| answer.strip_prefix("```\n"))
        .and_then(|body| body.strip_suffix("\n```"))
        .unwrap_or(answer);
    serde_json::from_str(json)
        .map_err(|_| "Локальная модель не вернула JSON с результатом проверки.".into())
}

fn review_prompt(scope: &str, round: u8) -> String {
    format!(
        r#"Full local review {round} of {MAX_REVIEWS}. Use post-code-review if available. Start from the current full diff for the task, every round. In Git, include staged and unstaged changes against HEAD and new untracked files belonging to the task. List changed paths first, then inspect each relevant file or diff hunk in bounded chunks to fit the context. Verify the whole change against the scope below, including after fixes. Run the project's standard build command for the affected project when a build applies, and run the relevant checks. Treat a confirmed build regression as a blocking finding and continue reviewing the full diff. If the build is required and cannot run, use blocked. Leave code edits to separate fix tasks. Collect all distinct, confirmed blocking findings before replying. Group tightly coupled defects into one coherent correction assignment when the selected worker can implement and verify them within its context. Split only for real dependencies, capacity or independent ownership, not one chat per symptom. Each assignment must specify every defect and its acceptance checks. Order genuinely separate fixes by dependencies.

Return only one JSON object as the final answer:
{{"status":"pass","summary":"checks passed, at most 360 characters"}}
{{"status":"fixes","findings":[{{"location":"file and line or symbol, at most 160 characters","issue":"observed defect and evidence, at most 360 characters","instructions":"concrete correction steps, relevant code pointers, constraints and edge cases; at most {FIX_INSTRUCTIONS_LIMIT} UTF-8 bytes","check":"focused acceptance check and expected result, at most 240 characters","model":"exact installed model tag","after":[]}}]}}
{{"status":"blocked","reason":"why the check cannot be completed, at most 360 characters"}}
Each instructions field is the actual fix worker's assignment: verified paths/symbols, correction sequence, invariants, edge cases and preserved behavior. Distinguish evidence from hypotheses; do not invent APIs/checks. Low needs exact before/after, Medium concrete steps and contracts, High bounded requirements. Keep JSON within 32000 UTF-8 bytes; omit raw source/logs and unrelated improvements.
Use after for separate assignments touching the same file or requiring earlier results, referring to earlier assignments by one-based position. Independent fixes can run in parallel using dynamic file locks and version checks; review runs after all fixes succeed. Never bypass file tools via run_command. Report a blocked verdict if an essential file is locked.
Use pass only after covering the full task diff and confirming essential acceptance criteria. A source inspection is not runtime or visual verification; include actual checks and limitations in summary/reason. For each fix, choose from the provided list and honor any model restrictions in the review scope. Low is only for trivial, fully specified mechanical fixes (typos, literal replacements, formatting); never delegate implementation or fixes requiring reasoning to Low. Medium is the minimum for writing code, debugging and refactoring. High is preferred for complex implementation, architectural or subtle behavioral fixes and review. Escalate after a failed attempt; never downgrade merely to save memory. Unclassified models require evidence of sufficient capability. Prefer a model with a passed Pi check when available. Use blocked if you cannot cover the full change or complete a necessary check. Keep the whole report compact, without source excerpts.

Review scope and acceptance criteria:
{scope}"#
    )
}

fn launch_prompt(scope: &str) -> String {
    format!(
        r#"The local review passed. Perform the requested local startup check through run_command. Limit this task to running and verifying the project. Return only a JSON verdict with one short single-line field and no raw logs:
{{"status":"pass","summary":"observed startup result"}}
{{"status":"blocked","reason":"what prevented startup or verification"}}

Startup goal:
{scope}"#
    )
}

#[cfg(test)]
mod brief_tests {
    use super::*;

    #[test]
    fn dashboard_review_retains_the_full_valid_implementation_brief() {
        let brief = format!("{}\nFinal acceptance: preserve the original API.", "a".repeat(5_000));
        let config = Config::for_dashboard("local".into(), &brief);
        assert_eq!(config.review.prompt, brief);
        let prompt = review_prompt(&config.review.prompt, 1);
        assert!(prompt.contains("Final acceptance: preserve the original API."));
        assert!(prompt.contains("\"instructions\""));
        assert!(prompt.contains("2000 UTF-8 bytes"));
    }

    #[test]
    fn independent_fixes_respect_routing_mode_and_exclude_reviewer() {
        assert!(!eligible_fix_model("local", "local", RoutingMode::Both, true));
        assert!(eligible_fix_model("local", "local", RoutingMode::Both, false));
        assert!(!eligible_fix_model("other", "local", RoutingMode::Rustingstrata, true));
        assert!(eligible_fix_model("rustingstrata::other", "local", RoutingMode::Rustingstrata, true));
        assert!(!eligible_fix_model("rustingstrata::other", "local", RoutingMode::Ollama, true));
    }

    #[test]
    fn final_review_does_not_need_fix_candidates() {
        let config = Config::for_dashboard("local".into(), "Review");
        let mut flow = Workflow::new(1, config);
        assert_eq!(flow.remaining_fix_slots(), 0);
        flow.stage = Stage::Review;
        assert_eq!(flow.remaining_fix_slots(), 16);
        flow.config.as_mut().unwrap().max_fixes = Some(2);
        flow.fixes = 1;
        assert_eq!(flow.remaining_fix_slots(), 1);
        flow.fixes = 2;
        assert_eq!(flow.remaining_fix_slots(), 0);
        flow.fixes = 0;
        flow.round = MAX_REVIEWS;
        assert_eq!(flow.remaining_fix_slots(), 0);
    }

    #[test]
    fn report_only_findings_cannot_schedule_a_fix() {
        let config = Config::for_dashboard("local".into(), "Review");
        let mut flow = Workflow::new(1, config);
        flow.stage = Stage::Review;
        let result = JobResult {
            text: "local\n{\"status\":\"fixes\",\"findings\":[{\"location\":\"src/a.rs\",\"issue\":\"missing guard\",\"instructions\":\"restore the guard\",\"check\":\"invalid input rejected\",\"model\":\"\"}]}".into(),
            stop_reason: None, truncated: false, context: None, work_progress: None,
        };
        assert!(flow.advance(&result, &[]).is_err());
        assert!(matches!(flow.quality_verdict(&result), Some(quality::Verdict::NeedsChanges)));
        flow.config.as_mut().unwrap().max_fixes = Some(0);
        assert!(flow.advance(&result, &[test_candidate("local")]).is_err());
    }

    #[test]
    fn persisted_legacy_findings_remain_readable() {
        let finding: Finding = serde_json::from_str(
            r#"{"location":"src/a.rs","issue":"missing guard","check":"guard rejects invalid input","model":"local","write_paths":["src/a.rs"]}"#,
        ).unwrap();
        assert!(finding.instructions.is_none());
    }
}
