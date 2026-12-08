use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader},
    path::PathBuf,
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{context, ollama, telemetry};
pub(crate) mod tasks;
pub(crate) mod long_context;
mod js_expression;

// Stable content revision, not a cryptographic signature.
pub(crate) fn stable_revision(bytes:&[u8])->String{
    let hash=bytes.iter().fold(0xcbf29ce484222325u64,|h,b|(h^u64::from(*b)).wrapping_mul(0x100000001b3));
    format!("{hash:016x}")
}

pub(crate) const PROMPT: &str = "Explain how a hash table works to a beginner. Cover hashing, collisions, and resizing. Give a short example and then describe the time complexity.";
pub(crate) const TOKEN_LIMIT: u32 = 128;
pub(crate) const SEED: u32 = 42;
pub(crate) const PROFILE_TASK: &str = "Output the integers from 1 to 200, separated by a space. Do not add an explanation.";

pub(crate) fn profile_fill_verified(window: u32, input: u64, output: u64) -> bool {
    input.saturating_mul(100) >= u64::from(window) * 95
        && input.saturating_add(output) <= u64::from(window) && output >= 64
}

pub(crate) fn profile_fill_prompt(rows: usize) -> String {
    let mut prompt = String::from("The following synthetic records are context for a memory benchmark. Ignore their values.\n");
    use std::fmt::Write as _;
    for index in 0..rows { let _ = writeln!(prompt, "Record {index}: amber copper river stone meadow archive"); }
    prompt.push_str(PROFILE_TASK);
    prompt
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ProfileFill {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    attempts: usize,
    verified: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Preparing,
    CheckingPi,
    CodeModeOff,
    CodeModeOn,
    LongContext,
    LoadingAndPrefill,
    Prefill,
    Generating,
    MeasuringMemory,
    Saving,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    description: String,
    pub(crate) pi_check: Option<bool>,
    pi_check_error: Option<String>,
    pub context_tokens: Option<u32>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) strata_load_options: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "is_zero_u64")]
    strata_calibration_revision: u64,
    pub(crate) think: Option<ollama::Think>,
    pub code_mode: bool,
    pub code_mode_benchmark: Option<CodeModeBenchmark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_long_context: Option<long_context::Profile>,
    pub latest: Option<Measurement>,
    pub memory_profile: Option<MemoryProfile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) provider_performance: Option<ProviderPerformance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) provider_profile: Option<ProviderProfile>,
    /// Independent fixed-window protocol; legacy Auto data remains separate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fixed_comparison: Option<Value>,
    last_cold_load: Option<ColdLoad>,
    average_run: Option<TimingAverage>,
    average_launch: Option<TimingAverage>,
}

fn is_zero_u64(value: &u64) -> bool { *value == 0 }

impl Record {
    // The revision is used only in profile identity, never sent to RS.
    pub(crate) fn strata_profile_options(&self) -> BTreeMap<String, Value> {
        let mut options = self.strata_load_options.clone();
        if self.strata_calibration_revision != 0 {
            options.insert("__lyra_calibration_revision".into(), json!(self.strata_calibration_revision));
        }
        options
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ProviderPerformance {
    pub measured_at_unix: u64,
    pub context_tokens: u32,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_model: Option<bool>,
    pub input_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: u64,
    pub prefill_ms: Option<f64>,
    pub generation_ms: Option<f64>,
    pub prefill_tokens_per_second: Option<f64>,
    pub generation_tokens_per_second: Option<f64>,
    pub memory: AgentMemory,
}

// RustingStrata does not expose per-runner allocation. Keep cold device
// measurements separate from Ollama's stronger per-runner verification.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ProviderPoint {
    // Near-full window measures lazily allocated cache; short probe supplies
    // the same low-occupancy speed comparison used by Ollama.
    pub sample: ProviderPerformance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_probe: Option<ProviderPerformance>,
    pub verified_gpu_bytes: Option<u64>,
    pub resident_gpu_bytes: Option<u64>,
    pub available_gpu_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_gpu_verified: Option<bool>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ProviderProfile {
    pub identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub points: Vec<ProviderPoint>,
    pub stopped_reason: Option<String>,
}
fn generation_slowdown_percent(rate: f64, reference: f64) -> Option<u8> {
    (rate <= 0.70 * reference).then(|| (100.0 * (1.0 - rate / reference)).round() as u8)
}

// Share the comparison policy, not the evidence requirements: each
// provider supplies only comparable speed probes with a verified window.
fn slowdown_at(tokens: u32, rate: f64, probes: impl Iterator<Item = (u32, f64)>) -> Option<u8> {
    let reference = probes.filter(|(window, _)| *window < tokens)
        .map(|(_, rate)| rate).reduce(f64::max)?;
    generation_slowdown_percent(rate, reference)
}

impl ProviderPoint {
    pub(crate) fn resource_bytes(&self, hybrid: bool) -> Option<(u64,u64)> {
        let v = self.verified_gpu_bytes?;
        let r = self.sample.memory.ram_peak_delta_bytes?;
        if !profile_fill_verified(self.sample.context_tokens,self.sample.input_tokens,self.sample.output_tokens) {
            return None;
        }
        // RS does not expose a reliable per-runner layer map. With hybrid
        // disabled, require the legacy full-GPU evidence recorded by the sampler.
        if !hybrid && self.full_gpu_verified != Some(true) { return None; }
        Some((v,r))
    }
    pub(crate) fn comparable_generation_rate(&self) -> Option<f64> {
        let probe = self.speed_probe.as_ref()?;
        if probe.context_tokens != self.sample.context_tokens || probe.output_tokens < 64 { return None; }
        probe.generation_tokens_per_second.filter(|rate| rate.is_finite() && *rate > 0.0)
    }
}

impl ProviderProfile {
    pub(crate) fn slowdown(&self, point: &ProviderPoint) -> Option<u8> {
        slowdown_at(point.sample.context_tokens, point.comparable_generation_rate()?,
            self.points.iter().filter_map(|p| Some((p.sample.context_tokens, p.comparable_generation_rate()?))))
    }
    pub(crate) fn speed_approved(&self, point: &ProviderPoint) -> bool {
        point.comparable_generation_rate().is_some() && self.slowdown(point).is_none()
    }
    pub(crate) fn fit_resources(&self, gpu: u64, ram: u64, hybrid: bool,
        adjust: impl Fn(u32, u64, u64) -> (u64, u64)) -> Option<u32> {
        fit_measured_windows(self.points.iter().filter_map(|p| {
            let (v, r) = p.resource_bytes(hybrid)?;
            if !self.speed_approved(p) { return None; }
            Some((p.sample.context_tokens, v, r))
        }), gpu, ram, adjust)
    }

}

// All counts are for the complete agent run, not just its final response.
// Missing provider usage stays unknown rather than silently becoming zero.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AgentUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub first_input_tokens: Option<u64>,
    pub peak_input_tokens: Option<u64>,
    pub generations: u64,
    pub direct_calls: u64,
    pub nested_calls: u64,
    pub code_mode_calls: u64,
    // None for old reports, not a misleading zero.
    pub code_mode_errors: Option<u64>,
    pub nested_tool_errors: Option<u64>,
    pub tool_errors: u64,
    pub successful_mcp_calls: u64,
    pub thinking_chars: u64,
    pub last_stop_reason: Option<String>,
}

impl AgentUsage {
    pub(crate) fn generation(&mut self, input: Option<u64>, output: Option<u64>) {
        let first = self.generations == 0;
        let add = |previous: Option<u64>, next: Option<u64>| {
            if first { next } else {
                previous.zip(next).map(|(a, b)| a.saturating_add(b))
            }
        };
        if first { self.first_input_tokens = input; }
        self.peak_input_tokens = if first { input } else { self.peak_input_tokens.zip(input).map(|(a,b)| a.max(b)) };
        self.input_tokens = add(self.input_tokens, input);
        self.output_tokens = add(self.output_tokens, output);
        self.generations = self.generations.saturating_add(1);
    }

    pub(crate) fn total(&self) -> Option<u64> {
        self.input_tokens.zip(self.output_tokens).map(|(a,b)| a.saturating_add(b))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CodeModeSample {
    pub passed: bool,
    pub elapsed_ms: u64,
    pub observed_context_tokens: Option<u64>,
    pub usage: Option<AgentUsage>,
    pub error: Option<String>,
    #[serde(default)]
    pub checks_passed: u32,
    #[serde(default)]
    pub checks_total: u32,
    #[serde(default)]
    pub memory: Option<AgentMemory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<String>,
}
#[derive(Clone,Debug,Default,Serialize,Deserialize)]
pub(crate) struct AgentMemory {
    pub gpu_peak_delta_bytes:Option<u64>,
    pub ram_peak_delta_bytes:Option<u64>,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
pub(crate) struct AgentTrial {
    pub scenario:String,pub repeat:usize,pub seed:u64,
    pub off:Option<CodeModeSample>,pub on:Option<CodeModeSample>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeModeBenchmark {
    pub(crate) measured_at_unix: u64,
    pub(crate) scenario: String,
    pub(crate) context_tokens: u32,
    #[serde(default)]
    pub(crate) context_source: Option<String>,
    pub(crate) off: Option<CodeModeSample>,
    pub(crate) on: Option<CodeModeSample>,
    pub(crate) stopped_reason: Option<String>,
    pub(crate) recommendation: Option<String>,
    #[serde(default)]
    pub(crate) expected_pairs: usize,
    #[serde(default)]
    pub(crate) trials: Vec<AgentTrial>,
    #[serde(default)]
    pub(crate) model_digest: Option<String>,
    #[serde(default)]
    pub(crate) ollama_version: Option<String>,
    #[serde(default)]
    pub(crate) scenario_recommendations: BTreeMap<String,String>,
    #[serde(default)]
    pub(crate) long_context: Option<CodeModeSample>,
    #[serde(default)]
    pub(crate) long_context_skip_reason: Option<String>,
    #[serde(default)]
    pub(crate) long_context_profile: Vec<long_context::Point>,
    #[serde(default)]
    pub(crate) environment: Option<Value>,
    #[serde(default)]
    pub(crate) review_samples: Vec<CodeModeSample>,
}

impl CodeModeBenchmark {
    pub(crate) fn identity_matches(&self, digest: Option<&String>, version: Option<&String>) -> Option<bool> {
        Some(self.model_digest.as_ref()? == digest? && self.ollama_version.as_ref()? == version?)
    }

    // Count executed attempts, not assertions or planned-but-unrun samples.
    // Passing a fixture is not a calibrated probability of real-world success.
    fn capability_counts<'a>(&self, samples: impl Iterator<Item=&'a CodeModeSample>, on: bool) -> Value {
        let samples: Vec<_> = samples.collect();
        let verified = |sample: &&CodeModeSample| sample.observed_context_tokens == Some(u64::from(self.context_tokens));
        let exercised = |sample: &&CodeModeSample| sample.usage.as_ref().is_some_and(|u|
            if on { u.code_mode_calls > 0 && u.nested_calls > 0 } else { u.code_mode_calls == 0 });
        let mut successful_ms: Vec<_> = samples.iter().copied().filter(verified).filter(exercised)
            .filter(|s|s.passed).map(|s|s.elapsed_ms).collect();
        successful_ms.sort_unstable();
        let median = if successful_ms.is_empty() { None } else {
            let n = successful_ms.len();
            Some((successful_ms[(n-1)/2] as f64 + successful_ms[n/2] as f64)/2.0)
        };
        json!({"attempted":samples.len(),"passed":samples.iter().filter(|s|s.passed).count(),
            "context_verified":samples.iter().copied().filter(verified).count(),
            "mode_exercised":samples.iter().copied().filter(exercised).count(),
            "verified_passed":successful_ms.len(),"verified_success_median_ms":median})
    }

    pub(crate) fn capabilities(&self) -> Value {
        let mut scenarios = serde_json::Map::new();
        for scenario in tasks::SCENARIOS {
            let rows = self.trials.iter().filter(|t|t.scenario==scenario.id());
            scenarios.insert(scenario.id().into(),json!({
                "off":self.capability_counts(rows.clone().filter_map(|t|t.off.as_ref()),false),
                "on":self.capability_counts(rows.filter_map(|t|t.on.as_ref()),true)
            }));
        }
        scenarios.insert("review".into(),json!({"off":self.capability_counts(self.review_samples.iter(),false)}));
        let points=&self.long_context_profile;
        scenarios.insert("long_context".into(),json!({"attempted_levels":points.len(),
            "verified_levels":points.iter().filter(|p|p.fill_verified&&p.cold_isolated&&p.observed_context==Some(u64::from(self.context_tokens))).count(),
            "passed_levels":points.iter().filter(|p|p.passed&&p.fill_verified&&p.cold_isolated&&p.observed_context==Some(u64::from(self.context_tokens))).map(|p|p.target_percent).collect::<Vec<_>>(),
            "measured_context":self.context_tokens}));
        json!({"scenarios":scenarios,"scope":"synthetic fixtures; observed counts, not real-task probabilities",
            "expected_repeats_per_mode":if self.scenario==tasks::SUITE {Some(tasks::REPEATS)}else{None}})
    }

    // Compact catalog view; detailed inspect still returns raw paired trials.
    pub(crate) fn scorecard_with_identity(&self, identity_matches: Option<bool>) -> Value {
        let stats = |on: bool, sample: Option<&CodeModeSample>| {
            let attempts = self.trials.iter().filter_map(|t| if on { t.on.as_ref() } else { t.off.as_ref() }).collect::<Vec<_>>();
            json!({"passed": attempts.iter().filter(|s| s.passed).count(), "attempted": attempts.len(),
                "tokens": sample.and_then(|s| s.usage.as_ref()).and_then(AgentUsage::total),
                "ms": sample.map(|s| s.elapsed_ms),
                "code_mode_calls": sample.and_then(|s| s.usage.as_ref()).map(|u| u.code_mode_calls),
                "code_mode_errors":sample.and_then(|s|s.usage.as_ref()).and_then(|u|u.code_mode_errors),
                "nested_tool_errors":sample.and_then(|s|s.usage.as_ref()).and_then(|u|u.nested_tool_errors)})
        };
        let by_scenario: BTreeMap<_,_> = tasks::SCENARIOS.into_iter().map(|scenario| {
            let rows = self.trials.iter().filter(|t| t.scenario == scenario.id()).collect::<Vec<_>>();
            let successes = |on: bool| rows.iter().filter_map(|t| if on { t.on.as_ref() } else { t.off.as_ref() }).filter(|s| s.passed).count();
            (scenario.id(), [successes(false), successes(true)])
        }).collect();
        let complete = self.expected_pairs > 0 && self.trials.len() == self.expected_pairs &&
            self.stopped_reason.is_none() && self.trials.iter().all(|t| t.off.is_some() && t.on.is_some());
        json!({"suite": self.scenario, "context": self.context_tokens, "context_source": self.context_source, "measured_at_unix": self.measured_at_unix,
            "identity_matches": identity_matches, "capabilities":self.capabilities(),
            "prompt_revision_matches":self.environment.as_ref().and_then(|env|env["prompt_revision"].as_str()).map(|revision|
                tasks::environment(None)["prompt_revision"].as_str()==Some(revision)),
            "environment":self.environment,"review":self.review_samples.iter().map(|s|json!({"passed":s.passed,"checks_passed":s.checks_passed,"checks_total":s.checks_total,"ms":s.elapsed_ms,"failure_kind":s.failure_kind,"usage":s.usage})).collect::<Vec<_>>(), "expected_per_mode": self.expected_pairs, "complete": complete,
            "off": stats(false, self.off.as_ref()), "on": stats(true, self.on.as_ref()),
            "passed_by_scenario_off_on": by_scenario,
            "scenario_recommendations": if identity_matches == Some(true) && self.scenario == tasks::SUITE { Some(&self.scenario_recommendations) } else { None },
            "long_context": self.long_context.as_ref().map(|sample| json!({"requested_context":32768,"observed_context":sample.observed_context_tokens,"passed":sample.passed,"checks_passed":sample.checks_passed,"checks_total":sample.checks_total,"first_input_tokens":sample.usage.as_ref().and_then(|u|u.first_input_tokens),"elapsed_ms":sample.elapsed_ms,"failure_kind":sample.failure_kind,"memory":sample.memory})),
            "long_context_skip_reason": self.long_context_skip_reason,
            "long_context_profile": self.long_context_profile.iter().map(long_context::Point::scorecard).collect::<Vec<_>>(),
            "recommendation": if identity_matches == Some(true) && complete && self.scenario == tasks::SUITE { self.recommendation.as_deref() } else { None }})
    }

    pub(crate) fn aggregate(&mut self) {
        self.off=aggregate_samples(self.trials.iter().filter_map(|t|t.off.as_ref()),self.expected_pairs);
        self.on=aggregate_samples(self.trials.iter().filter_map(|t|t.on.as_ref()),self.expected_pairs);
    }
    pub(crate) fn recommend_scenarios(&self) -> BTreeMap<String,String> {
        if self.scenario != tasks::SUITE || self.stopped_reason.is_some() { return BTreeMap::new(); }
        tasks::SCENARIOS.into_iter().filter_map(|scenario| {
            let trials: Vec<_> = self.trials.iter().filter(|t| t.scenario == scenario.id()).collect();
            if trials.len() != tasks::REPEATS || !(1..=tasks::REPEATS).all(|repeat| trials.iter().filter(|t| t.repeat == repeat).count() == 1) { return None; }
            // Actual nested calls in every ON repeat, not just enabled settings.
            if !trials.iter().all(|t| t.off.as_ref().zip(t.on.as_ref()).is_some_and(|(a,b)| comparable_pair(a,b,self.context_tokens))) { return None; }
            let off = aggregate_samples(trials.iter().filter_map(|t| t.off.as_ref()), tasks::REPEATS)?;
            let on = aggregate_samples(trials.iter().filter_map(|t| t.on.as_ref()), tasks::REPEATS)?;
            let winner = pair_winner(&off, &on, self.context_tokens)?;
            // Require the direction to hold on every repeat (small sample).
            if !trials.iter().all(|t| pair_winner(t.off.as_ref().unwrap(),t.on.as_ref().unwrap(),self.context_tokens).as_deref() == Some(winner.as_str())) { return None; }
            Some((scenario.id().into(), winner))
        }).collect()
    }

    pub(crate) fn recommend(&self) -> Option<String> {
        let (off, on) = (self.off.as_ref()?, self.on.as_ref()?);
        if self.expected_pairs==0 || self.trials.len()!=self.expected_pairs { return None; }
        if self.stopped_reason.is_some() { return None; }
        pair_winner(off,on,self.context_tokens)
    }
}

fn comparable_pair(off: &CodeModeSample, on: &CodeModeSample, context: u32) -> bool {
    off.passed && on.passed && off.observed_context_tokens == Some(u64::from(context)) &&
        on.observed_context_tokens == off.observed_context_tokens &&
        off.usage.as_ref().zip(on.usage.as_ref()).is_some_and(|(a,b)|
            a.code_mode_calls == 0 && a.nested_calls == 0 && b.code_mode_calls > 0 && b.nested_calls > 0)
}

fn pair_winner(off: &CodeModeSample, on: &CodeModeSample, context: u32) -> Option<String> {
    if !comparable_pair(off,on,context) { return None; }
    let (a,b) = (off.usage.as_ref()?,on.usage.as_ref()?);
    let (at,bt) = (a.total()?,b.total()?);
    if bt < at && on.elapsed_ms < off.elapsed_ms && b.tool_errors <= a.tool_errors { Some("on".into()) }
    else if at < bt && off.elapsed_ms < on.elapsed_ms && a.tool_errors <= b.tool_errors { Some("off".into()) }
    else { None }
}

fn aggregate_samples<'a>(iter:impl Iterator<Item=&'a CodeModeSample>,expected:usize)->Option<CodeModeSample>{
    let samples:Vec<_>=iter.collect();
    if samples.is_empty(){return None;}
    let context=samples[0].observed_context_tokens.filter(|c|samples.iter().all(|s|s.observed_context_tokens==Some(*c)));
    let usage=samples.iter().map(|s|s.usage.as_ref()).collect::<Option<Vec<_>>>().map(|rows|{
        let sum=|field:fn(&AgentUsage)->Option<u64>| rows.iter().try_fold(0u64,|n,r|Some(n.saturating_add(field(r)?)));
        AgentUsage{input_tokens:sum(|r|r.input_tokens),output_tokens:sum(|r|r.output_tokens),
            first_input_tokens:None,peak_input_tokens:rows.iter().map(|r|r.peak_input_tokens).collect::<Option<Vec<_>>>().and_then(|v|v.into_iter().max()),
            generations:rows.iter().map(|r|r.generations).sum(),direct_calls:rows.iter().map(|r|r.direct_calls).sum(),
            nested_calls:rows.iter().map(|r|r.nested_calls).sum(),code_mode_calls:rows.iter().map(|r|r.code_mode_calls).sum(),
            code_mode_errors:sum(|r|r.code_mode_errors),nested_tool_errors:sum(|r|r.nested_tool_errors),
            tool_errors:rows.iter().map(|r|r.tool_errors).sum(),successful_mcp_calls:rows.iter().map(|r|r.successful_mcp_calls).sum(),thinking_chars:rows.iter().map(|r|r.thinking_chars).sum(),last_stop_reason:None}
    });
    let peak=|field:fn(&AgentMemory)->Option<u64>|samples.iter().map(|s|field(s.memory.as_ref()?)).collect::<Option<Vec<_>>>().and_then(|v|v.into_iter().max());
    Some(CodeModeSample{passed:samples.len()==expected&&samples.iter().all(|s|s.passed),
        elapsed_ms:samples.iter().map(|s|s.elapsed_ms).sum(),observed_context_tokens:context,usage,
        error:samples.iter().find_map(|s|s.error.clone()),checks_passed:samples.iter().map(|s|s.checks_passed).sum(),
        checks_total:samples.iter().map(|s|s.checks_total).sum(),memory:Some(AgentMemory{gpu_peak_delta_bytes:peak(|m|m.gpu_peak_delta_bytes),ram_peak_delta_bytes:peak(|m|m.ram_peak_delta_bytes)}),answer_preview:None,answer_format:None,failure_kind:None})
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct TimingAverage {
    samples: u64,
    mean_ms: f64,
}

impl TimingAverage {
    fn with_sample(self, milliseconds: f64) -> Self {
        let samples = self.samples + 1;
        Self {
            samples,
            mean_ms: self.mean_ms + (milliseconds - self.mean_ms) / samples as f64,
        }
    }
}

impl Record {
    pub(crate) fn routing_settings(&self) -> Value {
        json!({
            "description": self.description, "context_tokens": self.context_tokens,
            "think": self.think, "code_mode": self.code_mode,
            "pi_check": self.pi_check, "pi_check_error": self.pi_check_error,
            "context_profile": if let Some(profile) = &self.provider_profile {
                json!({"points":profile.points.len(),"stopped_reason":profile.stopped_reason})
            } else if let Some(profile) = &self.memory_profile {
                json!({"points":profile.points.len(),"stopped_reason":profile.stopped_reason})
            } else { Value::Null },
        })
    }

    pub(crate) fn tools_unsupported(&self) -> bool {
        self.pi_check_error.as_deref().is_some_and(|error| {
            let error = error.to_ascii_lowercase();
            error.contains("tools are not supported") || error.contains("tool calling is not supported")
        })
    }

    fn average_run(&self) -> Option<TimingAverage> {
        // Earlier files only retained the latest measurement.
        self.average_run.or_else(|| {
            self.latest
                .as_ref()
                .map(|latest| TimingAverage::default().with_sample(latest.total_ms))
        })
    }

    fn average_launch(&self) -> Option<TimingAverage> {
        if let Some(profile) = &self.memory_profile {
            return profile.average_launch();
        }
        self.average_launch.or_else(|| {
            self.last_cold_load
                .as_ref()
                .map(|latest| TimingAverage::default().with_sample(latest.load_ms))
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct ColdLoad {
    measured_at: String,
    load_ms: f64,
    #[serde(default)]
    context_tokens: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Measurement {
    measured_at: String,
    was_loaded: bool,
    #[serde(default)]
    context_tokens: Option<u32>,
    #[serde(default)]
    measured_context_tokens: Option<u64>,
    #[serde(default)]
    model_ram_bytes: Option<u64>,
    #[serde(default)]
    model_vram_bytes: Option<u64>,
    #[serde(default)]
    ollama_total_bytes: Option<u64>,
    #[serde(default)]
    model_weight_bytes: Option<u64>,
    #[serde(default)]
    system_ram: Option<RamMeasurement>,
    #[serde(default)]
    gpu_memory: Vec<GpuMeasurement>,
    #[serde(default)]
    cold_isolated: bool,
    #[serde(default)]
    profile_gpu_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_ram_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_fill: Option<ProfileFill>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    generation_slowdown_percent: Option<u8>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    profile_failure_reason: Option<String>,
    #[serde(default)]
    token_memory_bytes_f16: Option<u64>,
    #[serde(default)]
    context_memory_bytes_f16: Option<u64>,
    load_ms: f64,
    total_ms: f64,
    prompt_ms: f64,
    generation_ms: f64,
    prompt_tokens: u64,
    cached_prompt_tokens: Option<u64>,
    generated_tokens: u64,
    prompt_tokens_per_second: Option<f64>,
    generated_tokens_per_second: Option<f64>,
    prompt: String,
    token_limit: u32,
    seed: u32,
    temperature: f64,
}

// GPU memory is device-wide, not a per-process counter. A cold isolated
// run supplies a useful allocation delta; a warm run does not.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct GpuMeasurement {
    uuid: String,
    name: String,
    total_bytes: u64,
    baseline_bytes: u64,
    sampled_peak_bytes: u64,
    final_bytes: Option<u64>,
    samples: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RamMeasurement {
    total_bytes: u64,
    baseline_bytes: u64,
    sampled_peak_bytes: u64,
    final_bytes: Option<u64>,
    samples: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ProfileIdentity {
    digest: String,
    ollama_version: String,
    gpu_uuid: String,
    driver_version: String,
    gpu_total_bytes: u64,
    // These are Lyra's visible environment settings, not an introspection
    // of an independently started daemon. See README.
    environment: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct MemoryProfile {
    identity: ProfileIdentity,
    points: Vec<Measurement>,
    stopped_reason: Option<String>,
}

fn environment() -> BTreeMap<String, String> {
    let mut result: BTreeMap<_, _> = ["OLLAMA_NUM_PARALLEL", "OLLAMA_KV_CACHE_TYPE", "OLLAMA_FLASH_ATTENTION",
     "OLLAMA_GPU_OVERHEAD", "OLLAMA_CONTEXT_LENGTH", "CUDA_VISIBLE_DEVICES"]
        .into_iter().map(|key| (key.to_owned(), std::env::var(key).unwrap_or_default())).collect();
    result.insert("LYRA_PROFILE_PROTOCOL".into(), "hybrid_v1".into());
    result
}

pub(crate) fn current_runtime_identity(metrics:&telemetry::Metrics, model:&str)->Option<String> {
    let digest=metrics.model_digests.as_ref()?.get(model)?.clone();
    let version=metrics.ollama_version.clone()?;
    let identity=identity(digest,version,&metrics.gpus)?;
    serde_json::to_vec(&identity).ok().map(|bytes|stable_revision(&bytes))
}

fn identity(digest: String, version: String, gpus: &[telemetry::Gpu]) -> Option<ProfileIdentity> {
    let [gpu] = gpus else { return None };
    if digest.is_empty() || version.is_empty() || gpu.uuid.is_empty() || gpu.driver_version.is_empty() {
        return None;
    }
    Some(ProfileIdentity {
        digest, ollama_version: version, gpu_uuid: gpu.uuid.clone(),
        driver_version: gpu.driver_version.clone(), gpu_total_bytes: gpu.vram.as_ref()?.total,
        environment: environment(),
    })
}

impl MemoryProfile {
    pub(crate) fn stopped_reason(&self) -> Option<&str> {
        self.stopped_reason.as_deref()
    }

    fn average_launch(&self) -> Option<TimingAverage> {
        let average = self.points.iter()
            .filter(|point| !point.was_loaded && point.load_ms.is_finite() && point.load_ms >= 0.0)
            .fold(TimingAverage::default(), |average, point| average.with_sample(point.load_ms));
        (average.samples > 0).then_some(average)
    }

    pub(crate) fn matches(&self, metrics: &telemetry::Metrics, model: &str) -> bool {
        let current = metrics.model_digests.as_ref().and_then(|digests| digests.get(model))
            .zip(metrics.ollama_version.as_ref())
            .and_then(|(digest, version)| identity(digest.clone(), version.clone(), &metrics.gpus));
        current.as_ref() == Some(&self.identity)
    }

    pub(crate) fn runtime_identity(&self) -> String {
        stable_revision(&serde_json::to_vec(&self.identity).unwrap_or_default())
    }

    // Select only measured, speed-approved windows with verified RAM and VRAM demand.
    pub(crate) fn fit_resources(&self, gpu:u64, ram:u64, weights:u64, maximum:u64, hybrid:bool,
        adjust:impl Fn(u32,u64,u64)->(u64,u64)) -> Option<u32> {
        fit_measured_windows(self.points.iter().filter_map(|p| {
            let tokens = p.context_tokens?;
            if u64::from(tokens) > maximum || self.generation_slowdown(p).is_some() { return None; }
            p.comparable_generation_rate()?;
            let (v, r) = p.resource_bytes(weights, hybrid)?;
            Some((tokens, v, r))
        }), gpu, ram, adjust)
    }

    fn generation_slowdown(&self, point: &Measurement) -> Option<u8> {
        // A large drop is a performance warning, not proof of RAM offload.
        slowdown_at(point.context_tokens?, point.comparable_generation_rate()?,
            self.points.iter().filter_map(|p| Some((p.context_tokens?, p.comparable_generation_rate()?))))
    }

    fn annotate_generation_slowdowns(&mut self) {
        let slowdowns: Vec<_> = self.points.iter().map(|point| self.generation_slowdown(point)).collect();
        for (point, slowdown) in self.points.iter_mut().zip(slowdowns) {
            point.generation_slowdown_percent = slowdown;
            point.profile_failure_reason = point.failure_reason();
        }
    }

    pub(crate) fn windows(&self)->impl Iterator<Item=u32> + '_ {
        self.points.iter().filter_map(|p|p.context_tokens)
    }
    pub(crate) fn speed_approved_at(&self,tokens:u64)->Option<bool> {
        let p=self.points.iter().find(|p|p.context_tokens.map(u64::from)==Some(tokens))?;
        Some(p.comparable_generation_rate().is_some() && self.generation_slowdown(p).is_none())
    }
    pub(crate) fn resources_at(&self,tokens:u64,weights:u64,hybrid:bool)->Option<(u64,u64)> {
        self.points.iter().find(|p|p.context_tokens.map(u64::from)==Some(tokens))?.resource_bytes(weights,hybrid)
    }

    pub(crate) fn resident_gpu_bytes(&self, tokens: u64, weights: u64) -> Option<u64> {
        let point = self.points.iter().find(|point| point.context_tokens.map(u64::from) == Some(tokens))?;
        point.verified_gpu_bytes(weights)?;
        let gpu = point.gpu_memory.first()?;
        Some(gpu.final_bytes?.saturating_sub(gpu.baseline_bytes))
    }
}

impl Measurement {
    fn comparable_generation_rate(&self) -> Option<f64> {
        if !self.cold_isolated || self.was_loaded || self.context_tokens.map(u64::from)!=self.measured_context_tokens
            || self.measured_context_tokens.is_none() || self.generated_tokens < 64 { return None; }
        self.generated_tokens_per_second.filter(|rate| rate.is_finite() && *rate > 0.0)
    }

    fn resource_bytes(&self, weights:u64, hybrid:bool) -> Option<(u64,u64)> {
        if !self.cold_isolated || self.was_loaded || weights==0
            || !self.profile_fill.as_ref().is_some_and(|fill|fill.verified)
            || self.context_tokens.map(u64::from)!=self.measured_context_tokens {return None;}
        let total=self.ollama_total_bytes.filter(|bytes|*bytes>0)?;
        let vram=self.model_vram_bytes.filter(|bytes|*bytes<=total)?;
        if !hybrid && self.verified_gpu_bytes(weights).is_none() {return None;}
        let [gpu]=self.gpu_memory.as_slice() else {return None;};
        let ram=self.system_ram.as_ref()?;
        if gpu.samples<2 || ram.samples<2 {return None;}
        let peak=gpu.sampled_peak_bytes.saturating_sub(gpu.baseline_bytes);
        let resident=gpu.final_bytes?.saturating_sub(gpu.baseline_bytes);
        if vram>0 && resident<vram.saturating_mul(9)/10 {return None;}
        let ram_peak=ram.sampled_peak_bytes.saturating_sub(ram.baseline_bytes);
        let host=ram_peak.max(total.saturating_sub(vram));
        if peak.max(vram).saturating_add(host)<weights.saturating_mul(95)/100 {return None;}
        Some((peak.max(vram),host))
    }

    fn verified_gpu_bytes(&self, weights: u64) -> Option<u64> {
        self.verify_gpu(weights).ok()
    }

    fn verify_gpu(&self, weights: u64) -> Result<u64, &'static str> {
        if !self.cold_isolated || self.was_loaded { return Err("Не удалось подтвердить холодный изолированный запуск."); }
        if self.measured_context_tokens.is_none() || self.context_tokens.map(u64::from) != self.measured_context_tokens {
            return Err("Фактический контекст не совпадает с запрошенным или неизвестен.");
        }
        if self.profile_fill.as_ref().is_some_and(|fill| !fill.verified) {
            return Err("Не подтверждено заполнение не менее 95% контекста.");
        }
        if weights == 0 { return Err("Размер весов модели неизвестен."); }
        let total = self.ollama_total_bytes.ok_or("Ollama не сообщила общий объём памяти runner.")?;
        let vram = self.model_vram_bytes.ok_or("Ollama не сообщила объём VRAM runner.")?;
        // Require both Ollama's full-GPU signal and independent physical evidence.
        if total == 0 || vram.saturating_mul(100) < total.saturating_mul(95) {
            return Err("Ollama не подтвердила почти полное размещение на GPU.");
        }
        let [gpu] = self.gpu_memory.as_slice() else { return Err("Нет замера единственного GPU."); };
        let physical = gpu.sampled_peak_bytes.saturating_sub(gpu.baseline_bytes);
        let final_delta = gpu.final_bytes.ok_or("Нет финального замера VRAM.")?.saturating_sub(gpu.baseline_bytes);
        if gpu.samples < 2 { return Err("Недостаточно замеров VRAM."); }
        if physical < weights.saturating_mul(95) / 100 || final_delta < weights.saturating_mul(90) / 100 {
            return Err("Физические замеры VRAM не подтверждают размещение весов модели на GPU.");
        }
        Ok(physical.max(vram))
    }

    fn failure_reason(&self) -> Option<String> {
        if let Some(percent) = self.generation_slowdown_percent {
            return Some(format!("Скорость генерации снизилась на {percent}% относительно меньшего контекста."));
        }
        if self.comparable_generation_rate().is_none() {
            return Some("Скорость или фактический контекст не подтверждены.".into());
        }
        None
    }

    pub fn auto_context_tokens(&self) -> Option<u64> {
        self.context_tokens.is_none().then_some(self.measured_context_tokens).flatten()
    }
}

type Records = BTreeMap<String, Record>;

pub struct Store {
    path: PathBuf,
    registered: Mutex<BTreeSet<String>>,
    cache: lyra_workspace::storage::JsonCache<Records>,
}

impl Store {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path: path.unwrap_or_else(default_path),
            registered: Mutex::default(),
            cache: Default::default(),
        }
    }

    pub(crate) fn for_rustingstrata(ollama_path: Option<&std::path::Path>) -> Self {
        let path = match ollama_path {
            Some(path) => {
                let mut name = path.file_stem().unwrap_or_default().to_os_string();
                name.push("-rustingstrata.json");
                path.with_file_name(name)
            }
            None => default_path().with_file_name("model-benchmarks-rustingstrata.json"),
        };
        Self::new(Some(path))
    }

    pub fn register(&self, names: &[String]) -> io::Result<()> {
        let mut registered = self.registered.lock().expect("benchmark registry lock");
        if names.iter().all(|name| registered.contains(name)) {
            return Ok(());
        }
        self.update(|records| {
            let before = records.len();
            for name in names {
                records.entry(name.clone()).or_default();
            }
            records.len() != before
        })?;
        registered.extend(names.iter().cloned());
        Ok(())
    }

    pub fn get(&self, model: &str) -> io::Result<Record> {
        let mut record = self.snapshot()?.get(model).cloned().unwrap_or_default();
        record.average_run = record.average_run();
        record.average_launch = record.average_launch();
        if let Some(profile) = &mut record.memory_profile {
            profile.annotate_generation_slowdowns();
        }
        Ok(record)
    }

    pub(crate) fn model_names(&self) -> io::Result<Vec<String>> {
        Ok(self.snapshot()?.iter().filter_map(|(name, record)| {
            (record.memory_profile.is_some() || record.latest.is_some()
                || record.provider_performance.is_some() || record.provider_profile.is_some() || record.code_mode_benchmark.is_some()
                || record.pi_check.is_some() || record.pi_check_error.is_some()
                || record.fixed_comparison.is_some() || record.native_long_context.is_some()).then(|| name.clone())
        }).collect())
    }

    // A single editable analysis for the entire benchmark catalog. Kept out of
    // per-model descriptions and never interpreted as executable instructions.
    pub(crate) fn benchmark_export(&self)->io::Result<Value>{
        let records=self.snapshot()?;
        let revision=Self::benchmark_revision(&records)?;
        Ok(json!({"revision":revision,"comparison_protocol":"benchmark_v5_fixed_4k","models":&*records}))
    }

    fn benchmark_revision(records:&Records)->io::Result<String>{
        let data: BTreeMap<_,_>=records.iter().filter(|(_,r)|r.latest.is_some()||r.memory_profile.is_some()||r.provider_performance.is_some()||r.provider_profile.is_some()||r.code_mode_benchmark.is_some()||r.pi_check.is_some()||r.pi_check_error.is_some()||r.fixed_comparison.is_some()||r.native_long_context.is_some()).map(|(name,r)| {
            let mut data = json!({"latest":r.latest,"memory_profile":r.memory_profile,"agent":r.code_mode_benchmark,"pi":r.pi_check,"pi_error":r.pi_check_error,"thinking":r.think,"context":r.context_tokens});
            // Preserve existing Ollama analysis revisions; include provider-specific
            // speed measurements only when actually present.
            if let Some(performance) = &r.provider_performance {
                data["provider_performance"] = json!(performance);
            }
            if let Some(profile) = &r.provider_profile { data["provider_profile"] = json!(profile); }
            if let Some(comparison) = &r.fixed_comparison { data["fixed_comparison"] = comparison.clone(); }
            if let Some(profile) = &r.native_long_context { data["native_long_context"] = json!(profile); }
            (name, data)
        }).collect();
        Ok(stable_revision(&serde_json::to_vec(&json!({"data":data,"environment":tasks::environment(None)})).map_err(io::Error::other)?))
    }

    fn combined_records(&self, other: &Self) -> io::Result<Records> {
        let mut records = self.read()?;
        records.extend(other.read()?);
        Ok(records)
    }

    pub(crate) fn combined_analysis(&self, other: &Self) -> io::Result<Value> {
        let revision = Self::benchmark_revision(&self.combined_records(other)?)?;
        self.read_analysis("both.analysis.json", revision)
    }

    pub(crate) fn benchmark_analysis(&self)->io::Result<Value>{
        let records = self.snapshot()?;
        let revision=Self::benchmark_revision(&records)?;
        self.read_analysis("analysis.json", revision)
    }

    fn read_analysis(&self, extension: &str, revision: String) -> io::Result<Value> {
        let saved:Value=match fs::read(self.path.with_extension(extension)){
            Ok(bytes)=>serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>json!({"markdown":"","revision":null}),
            Err(e)=>return Err(e),
        };
        Ok(json!({"markdown":saved["markdown"],"revision":saved["revision"],"current_revision":revision,"stale":saved["revision"].as_str().is_some_and(|r|r!=revision)}))
    }

    pub(crate) fn save_combined_analysis(&self, other: &Self, markdown: String, revision: String) -> io::Result<bool> {
        self.save_analysis_record(Some(other), "both.analysis.json", markdown, revision)
    }

    pub(crate) fn save_benchmark_analysis(&self,markdown:String,revision:String)->io::Result<bool>{
        self.save_analysis_record(None, "analysis.json", markdown, revision)
    }

    fn save_analysis_record(&self, other: Option<&Self>, extension: &str, markdown: String, revision: String) -> io::Result<bool> {
        if markdown.len()>65536{return Err(io::Error::new(io::ErrorKind::InvalidInput,"Analysis exceeds 64 KiB"));}
        if let Some(dir)=self.path.parent().filter(|p|!p.as_os_str().is_empty()){fs::create_dir_all(dir)?;}
        let lock=fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.path.with_extension("json.lock"))?;
        lock.lock()?;
        // Both stores are locked in a fixed order; single-provider updates
        // take only their own lock. The combined revision cannot change during save.
        let _other_lock = if let Some(other) = other {
            if let Some(dir) = other.path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(dir)?;
            }
            let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(other.path.with_extension("json.lock"))?;
            lock.lock()?;
            Some(lock)
        } else { None };
        let mut records = self.read_disk()?;
        if let Some(other) = other { records.extend(other.read_disk()?); }
        if revision!=Self::benchmark_revision(&records)?{return Ok(false);}
        let target=self.path.with_extension(extension);
        lyra_workspace::storage::write_json_pretty(&target, &json!({"markdown":markdown,"revision":revision}))?;
        Ok(true)
    }

    pub(crate) fn known_models(&self) -> io::Result<Vec<String>> {
        Ok(self.snapshot()?.keys().cloned().collect())
    }

    pub fn describe(&self, model: String, description: String) -> io::Result<()> {
        self.set_provider_preferences(model, Some(description), None)
    }

    pub(crate) fn set_provider_preferences(&self, model: String, description: Option<String>, code_mode: Option<bool>) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            let mut changed = false;
            if let Some(description) = description {
                changed |= record.description != description;
                record.description = description;
            }
            if let Some(code_mode) = code_mode {
                changed |= record.code_mode != code_mode;
                record.code_mode = code_mode;
            }
            changed
        })
    }

    pub(crate) fn note_strata_calibration_attempt(&self, model: String) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            record.strata_calibration_revision = record.strata_calibration_revision.saturating_add(1);
            true
        })
    }

    pub(crate) fn set_strata_settings(&self, model: String, tokens: Option<u32>, options: BTreeMap<String, Value>) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            let changed = record.context_tokens != tokens || record.strata_load_options != options;
            record.context_tokens = tokens;
            record.strata_load_options = options;
            changed
        })
    }

    pub fn set_context(&self, model: String, tokens: Option<u32>) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            let changed = record.context_tokens != tokens;
            record.context_tokens = tokens;
            changed
        })
    }

    pub fn set_code_mode(&self, model: String, enabled: bool) -> io::Result<()> {
        self.set_provider_preferences(model, None, Some(enabled))
    }

    pub(crate) fn set_thinking(
        &self,
        model: String,
        think: Option<ollama::Think>,
    ) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            let changed = record.think != think;
            record.think = think;
            changed
        })
    }

    pub fn save_pi_check(&self, model: String, result: Result<bool, String>) -> io::Result<()> {
        self.update(|records| {
            let record = records.entry(model).or_default();
            match result {
                Ok(passed) => {
                    record.pi_check = Some(passed);
                    record.pi_check_error = None;
                }
                Err(error) => {
                    record.pi_check = None;
                    record.pi_check_error = Some(error);
                }
            }
            true
        })
    }

    pub fn save_code_mode_benchmark(&self, model: String, result: CodeModeBenchmark) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().code_mode_benchmark = Some(result);
            true
        })
    }

    pub(crate) fn save_native_long_context(&self, model: String, profile: long_context::Profile) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().native_long_context = Some(profile);
            true
        })
    }

    pub fn save_profile(&self, model: String, profile: MemoryProfile) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().memory_profile = Some(profile);
            true
        })
    }

    pub(crate) fn save_provider_profile(&self, model: String, profile: ProviderProfile) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().provider_profile = Some(profile);
            true
        })
    }

    pub(crate) fn save_fixed_comparison(&self, model: String, comparison: Value) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().fixed_comparison = Some(comparison);
            true
        })
    }

    pub(crate) fn save_provider_performance(&self, model: String, sample: ProviderPerformance) -> io::Result<()> {
        self.update(|records| {
            records.entry(model).or_default().provider_performance = Some(sample);
            true
        })
    }

    fn snapshot(&self) -> io::Result<std::sync::Arc<Records>> {
        self.cache.read(&self.path, || self.read_disk())
    }

    fn read(&self) -> io::Result<Records> { Ok((*self.snapshot()?).clone()) }

    fn read_disk(&self) -> io::Result<Records> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Records::new()),
            Err(error) => Err(error),
        }
    }

    fn update(&self, edit: impl FnOnce(&mut Records) -> bool) -> io::Result<()> {
        if let Some(directory) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            fs::create_dir_all(directory)?;
        }
        // Lock a separate file so replacing the JSON keeps the lock valid for other Lyra processes.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))?;
        lock.lock()?;

        let mut records = self.read_disk()?;
        if edit(&mut records) {
            lyra_workspace::storage::write_json_pretty(&self.path, &records)?;
            self.cache.invalidate();
        }
        Ok(())
    }
}

fn default_path() -> PathBuf {
    crate::data_directory().join("benchmarks/model-benchmarks.json")
}

#[cfg(test)]
#[test]
fn provider_benchmark_files_are_independent() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("custom.json");
    let ollama = Store::new(Some(path.clone()));
    let strata = Store::for_rustingstrata(Some(&path));
    ollama.save_pi_check("same-model".into(), Ok(true)).unwrap();
    strata.save_pi_check("same-model".into(), Ok(false)).unwrap();
    assert_eq!(ollama.get("same-model").unwrap().pi_check, Some(true));
    assert_eq!(strata.get("same-model").unwrap().pi_check, Some(false));
    assert!(temp.path().join("custom-rustingstrata.json").is_file());
}

#[cfg(test)]
#[test]
fn native_long_context_does_not_change_pi_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(Some(temp.path().join("benchmarks.json")));
    store.save_pi_check("model".into(), Ok(false)).unwrap();
    store.save_native_long_context("model".into(), long_context::Profile {
        protocol: "native_long_context_v1".into(),
        measured_at_unix: 1,
        context_tokens: 4096,
        context_source: "manual".into(),
        points: vec![long_context::Point::new(4096, 25, 100, 1)],
        stopped_reason: None,
    }).unwrap();
    let record = store.get("model").unwrap();
    assert_eq!(record.pi_check, Some(false));
    assert!(record.code_mode_benchmark.is_none());
    assert_eq!(record.native_long_context.unwrap().points[0].target_percent, 25);
}

#[derive(Deserialize)]
struct Generation {
    created_at: String,
    load_duration: u64,
    total_duration: u64,
    prompt_eval_count: Option<u64>,
    prompt_eval_cached_count: Option<u64>,
    prompt_eval_duration: Option<u64>,
    eval_count: u64,
    eval_duration: u64,
}

pub(crate) fn gpu_snapshot() -> Vec<telemetry::Gpu> {
    tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map(|runtime| runtime.block_on(telemetry::nvidia())).unwrap_or_default()
}

pub(crate) struct GpuSampler {
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<(Vec<GpuMeasurement>, Option<RamMeasurement>)>>,
}

impl GpuSampler {
    pub(crate) fn start() -> Self {
        let baseline = gpu_snapshot();
        let ram_baseline = telemetry::system_memory();
        let (stop, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            let mut rows: Vec<_> = baseline.into_iter().filter_map(|gpu| {
                let mem = gpu.vram?;
                Some(GpuMeasurement { uuid: gpu.uuid, name: gpu.name, total_bytes: mem.total,
                    baseline_bytes: mem.used, sampled_peak_bytes: mem.used, final_bytes: None, samples: 0 })
            }).collect();
            let mut ram = ram_baseline.map(|mem| RamMeasurement { total_bytes: mem.total,
                baseline_bytes: mem.used, sampled_peak_bytes: mem.used, final_bytes: None, samples: 0 });
            let sample = |rows: &mut Vec<GpuMeasurement>, ram: &mut Option<RamMeasurement>, final_sample: bool| {
                if let Some(row) = ram.as_mut()
                    && let Some(mem) = telemetry::system_memory()
                    && mem.total == row.total_bytes
                {
                    row.sampled_peak_bytes = row.sampled_peak_bytes.max(mem.used);
                    row.samples = row.samples.saturating_add(1);
                    if final_sample { row.final_bytes = Some(mem.used); }
                }
                for gpu in gpu_snapshot() {
                    if let Some(row) = rows.iter_mut().find(|row| row.uuid == gpu.uuid)
                        && let Some(mem) = gpu.vram
                        && mem.total == row.total_bytes
                    {
                        row.sampled_peak_bytes = row.sampled_peak_bytes.max(mem.used);
                        row.samples = row.samples.saturating_add(1);
                        if final_sample { row.final_bytes = Some(mem.used); }
                    }
                }
            };
            if rows.is_empty() && ram.is_none() { return (rows, ram); }
            loop {
                match receiver.recv_timeout(Duration::from_millis(200)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => sample(&mut rows, &mut ram, false),
                    _ => { sample(&mut rows, &mut ram, true); break; }
                }
            }
            (rows, ram)
        });
        Self { stop, thread: Some(thread) }
    }

    pub(crate) fn finish_comparison(self) -> Value {
        let (gpu, ram) = self.finish();
        let peak_gpu = (!gpu.is_empty() && gpu.iter().all(|row| row.samples >= 2))
            .then(|| gpu.iter().map(|row| row.sampled_peak_bytes.saturating_sub(row.baseline_bytes)).sum::<u64>());
        let peak_ram = ram.as_ref().filter(|row| row.samples >= 2)
            .map(|row| row.sampled_peak_bytes.saturating_sub(row.baseline_bytes));
        json!({"gpu_peak_delta_bytes":peak_gpu,"ram_peak_delta_bytes":peak_ram,"gpu_samples":gpu,"ram_samples":ram})
    }

    pub(crate) fn finish_agent(self)->AgentMemory {
        let (gpu,ram)=self.finish();
        AgentMemory{gpu_peak_delta_bytes:(!gpu.is_empty()&&gpu.iter().all(|g|g.samples>=2)).then(||gpu.iter().map(|g|g.sampled_peak_bytes.saturating_sub(g.baseline_bytes)).sum()),
            ram_peak_delta_bytes:ram.filter(|r|r.samples>=2).map(|r|r.sampled_peak_bytes.saturating_sub(r.baseline_bytes))}
    }
    // Same physical thresholds as Ollama, but without its separate runner
    // residency signal. Require a cold start and independent final sample.
    pub(crate) fn finish_provider(self, weights: Option<u64>) -> (AgentMemory, Option<u64>, Option<u64>, Option<u64>, Option<bool>) {
        let (gpu, ram) = self.finish();
        let memory = AgentMemory {
            gpu_peak_delta_bytes: (!gpu.is_empty() && gpu.iter().all(|g| g.samples >= 2))
                .then(|| gpu.iter().map(|g| g.sampled_peak_bytes.saturating_sub(g.baseline_bytes)).sum()),
            ram_peak_delta_bytes: ram.filter(|r| r.samples >= 2).map(|r| r.sampled_peak_bytes.saturating_sub(r.baseline_bytes)),
        };
        let evidence = (|| {
            let weights = weights.filter(|bytes| *bytes > 0)?;
            let [g] = gpu.as_slice() else { return None; };
            if g.samples < 2 { return None; }
            let peak = g.sampled_peak_bytes.saturating_sub(g.baseline_bytes);
            let resident = g.final_bytes?.saturating_sub(g.baseline_bytes);
            let ram_peak = memory.ram_peak_delta_bytes?;
            let full_gpu = peak >= weights.saturating_mul(95)/100 && resident >= weights.saturating_mul(90)/100;
            if peak.saturating_add(ram_peak) < weights.saturating_mul(95)/100 || peak == 0 {return None;}
            Some((peak, resident, g.total_bytes.saturating_sub(g.baseline_bytes), full_gpu))
        })();
        let (peak, resident, available, full_gpu) = evidence.map(|(p,r,a,f)| (Some(p),Some(r),Some(a),Some(f))).unwrap_or_default();
        (memory, peak, resident, available, full_gpu)
    }
    fn finish(mut self) -> (Vec<GpuMeasurement>, Option<RamMeasurement>) {
        let _ = self.stop.send(());
        self.thread.take().and_then(|thread| thread.join().ok()).unwrap_or_default()
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

pub(crate) fn profile_windows(maximum: u64) -> Vec<u32> {
    let maximum = maximum.min(u64::from(u32::MAX)) as u32;
    if maximum == 0 { return Vec::new(); }
    let mut windows = Vec::new();
    let mut next = 4096u32.min(maximum);
    loop {
        windows.push(next);
        if next == maximum { break; }
        next = next.saturating_mul(2).min(maximum);
    }
    windows
}

// Only provider-verified, speed-approved samples reach this policy. Never
// extrapolate a window or allow a runtime-rejected demand to become eligible.
fn fit_measured_windows(
    points: impl Iterator<Item = (u32, u64, u64)>,
    gpu: u64, ram: u64,
    adjust: impl Fn(u32, u64, u64) -> (u64, u64),
) -> Option<u32> {
    points.filter_map(|(tokens, v, r)| {
        let (v, r) = adjust(tokens, v, r);
        (v != u64::MAX && r != u64::MAX && v <= gpu && r <= ram).then_some(tokens)
    }).max()
}

// Shared ascending search with refinement after the first failed window.
// Providers remain responsible for confirming the ceiling, memory and speed.
pub(crate) struct ProfileSearch {
    windows: std::vec::IntoIter<u32>,
    lower: Option<u32>,
    upper: Option<u32>,
}

impl ProfileSearch {
    pub(crate) fn new(maximum: u64) -> Self {
        Self { windows: profile_windows(maximum).into_iter(), lower: None, upper: None }
    }

    pub(crate) fn set_remaining_ceiling(&mut self, maximum: u64, attempted: u32) {
        self.windows = profile_windows(maximum).into_iter();
        while self.windows.as_slice().first().is_some_and(|&tokens| tokens <= attempted) {
            self.windows.next();
        }
    }

    pub(crate) fn next(&mut self) -> Option<u32> {
        match (self.lower, self.upper) {
            (Some(low), Some(high)) if high.saturating_sub(low) > 2048 => {
                let mid = (low + (high - low) / 2) / 1024 * 1024;
                (mid > low && mid < high).then_some(mid)
            }
            (_, Some(_)) => None,
            (_, None) => self.windows.next(),
        }
    }

    pub(crate) fn record(&mut self, tokens: u32, valid: bool) {
        if valid { self.lower = Some(tokens); } else { self.upper = Some(tokens); }
    }
}

const USER_STOPPED: &str = "Прогон остановлен пользователем.";

pub(crate) fn profile_resource_budget(limits:context::ResourceLimits)->Option<(u64,u64)> {
    let gpus=gpu_snapshot();
    let [gpu]=gpus.as_slice() else {return None;};
    let v=gpu.vram.as_ref()?;
    let r=telemetry::system_memory()?;
    Some((context::gpu_budget(limits.vram_available(v.total,v.used,0),1),limits.ram_budget(r.total,r.used)))
}

pub fn measure_profile(
    model: &str,
    mut on_stage: impl FnMut(Stage),
    should_stop: impl Fn() -> bool,
    check_other_engine: impl Fn() -> Result<(), String>,
    limits: context::ResourceLimits,
) -> Result<MemoryProfile, String> {
    if should_stop() { return Err(USER_STOPPED.into()); }
    let estimate = context::estimate(model).ok_or("Model metadata unavailable")?;
    let maximum = estimate.max_context_tokens.ok_or("Model context ceiling unknown")?;
    let catalog = ollama::model_catalog_details().ok_or("Ollama catalog unavailable")?;
    let (weights, digest) = catalog.get(model).ok_or("Model not found in catalog")?;
    let weights = weights.ok_or("Model weight size unavailable")?;
    let digest = digest.clone().ok_or("Model digest unavailable")?;
    let version = ollama::server_version().ok_or("Ollama version unavailable")?;
    let identity = identity(digest, version, &gpu_snapshot())
        .ok_or("Full profiling currently requires exactly one measurable NVIDIA GPU")?;
    let loaded = ollama::running_models().ok_or("Cannot inspect loaded models")?;
    if loaded.iter().any(|entry| {
        entry.is_pinned() || (!ollama::same_model(&entry.name, model) && !context::is_alias(&entry.name))
    }) {
        return Err("Unpin Ollama models and unload external runners before full profiling".into());
    }
    if should_stop() { return Err(USER_STOPPED.into()); }
    ollama::unload_idle_profiles(&loaded, |_| false)?;
    if loaded.iter().any(|entry| ollama::same_model(&entry.name, model)) {
        ollama::change_model(model, ollama::ModelAction::Unload, None)?;
    }
    let mut profile = MemoryProfile { identity, points: Vec::new(), stopped_reason: None };
    let mut search = ProfileSearch::new(maximum);
    // Refine the first window that exceeds the Auto budget or slows down sharply.
    loop {
        if should_stop() {
            profile.stopped_reason = Some(USER_STOPPED.into());
            break;
        }
        let Some(tokens) = search.next() else { break; };
        if let Err(error) = check_other_engine() {
            profile.stopped_reason = Some(error);
            break;
        }
        match ollama::running_models() {
            Some(before) if before.is_empty() => {}
            _ => {
                profile.stopped_reason = Some("Cannot verify cold isolation: another model remains loaded or Ollama unavailable".into());
                break;
            }
        }
        if should_stop() {
            profile.stopped_reason = Some(USER_STOPPED.into());
            break;
        }
        // Preflight against the current physical headroom. Backend placement
        // is automatic, so this is not a hard in-flight allocation limiter.
        let budget=profile_resource_budget(limits);
        let Some((gpu,ram))=budget else {profile.stopped_reason=Some("Memory telemetry unavailable".into());break;};
        if weights>gpu.saturating_add(if limits.hybrid {ram}else{0}) {
            profile.stopped_reason=Some("Model weights exceed combined resource budget".into());break;
        }
        match measure(model, Some(tokens), &mut on_stage, &should_stop) {
            Ok(mut point) => {
                if let Err(error) = check_other_engine() {
                    profile.stopped_reason = Some(error);
                    break;
                }
                let measured=point.resource_bytes(weights,true);
                point.profile_gpu_bytes=measured.map(|(v,_)|v);
                point.profile_ram_bytes=measured.map(|(_,r)|r);
                let fits=point.resource_bytes(weights,limits.hybrid).is_some_and(|(v,r)|v<=gpu && r<=ram);
                let verified=measured.is_some();
                let slowdown = profile.generation_slowdown(&point);
                profile.points.push(point);
                let speed_valid=profile.points.last().is_some_and(|p|p.comparable_generation_rate().is_some());
                let valid = fits && speed_valid && slowdown.is_none();
                search.record(tokens, valid);
                if !valid {
                    profile.stopped_reason = Some(if let Some(percent) = slowdown {
                        format!("At {tokens} tokens generation slowed by {percent}% compared with a smaller verified window")
                    } else if verified {
                        format!("At {tokens} tokens the measured RAM/VRAM peak exceeded the resource budget or hybrid policy")
                    } else {
                        format!("At {tokens} tokens full-window RAM/VRAM evidence could not be verified")
                    });
                }
            }
            Err(error) => {
                search.record(tokens, false);
                profile.stopped_reason = Some(format!("{tokens} tokens: {error}"));
            }
        }
    }
    if profile.points.is_empty() && let Some(reason) = profile.stopped_reason {
        return Err(reason);
    }
    profile.points.sort_by_key(|point| point.context_tokens);
    Ok(profile)
}

fn measure(
    model: &str,
    context_tokens: Option<u32>,
    mut on_stage: impl FnMut(Stage),
    should_stop: impl Fn() -> bool,
) -> Result<Measurement, String> {
    let backend = context::backend_model(model, context_tokens)?;
    let loaded = ollama::running_models().ok_or("Не удалось проверить память Ollama.")?;
    let resident = loaded
        .iter()
        .find(|entry| ollama::same_model(&entry.name, &backend));
    let was_loaded = resident.is_some_and(|entry| {
        context_tokens
            .zip(entry.context_length)
            .is_none_or(|(expected, actual)| u64::from(expected) == actual)
    });
    let mut request = json!({
        "model": backend,
        "messages": [{"role":"user","content":PROMPT}],
        "stream": true,
        "think": false,
        "options": { "num_predict": TOKEN_LIMIT, "seed": SEED, "temperature": 0.0 }
    });
    if let Some(tokens) = context_tokens {
        request["options"]["num_ctx"] = json!(tokens);
    }
    if let Some(keep_alive) = retention(resident) {
        request["keep_alive"] = keep_alive;
    }
    if context_tokens.is_some() && resident.is_none() {
        request["keep_alive"] = json!("5m");
    }
    on_stage(if was_loaded {
        Stage::Prefill
    } else {
        Stage::LoadingAndPrefill
    });
    let model_weight_bytes = ollama::model_catalog().and_then(|catalog| catalog.get(model).copied().flatten());
    let sampler = GpuSampler::start();
    let generation = (|| {
        let response = ollama::agent(Duration::from_secs(300))
        .post("http://127.0.0.1:11434/api/chat")
        .send_json(request)
        .map_err(|error| match error {
            ureq::Error::Status(status, response) => {
                let reason = response.into_json::<Value>().ok();
                let detail = reason
                    .as_ref()
                    .and_then(|body| body["error"].as_str())
                    .unwrap_or("Проверьте, поддерживает ли модель генерацию текста.");
                format!("Ollama (HTTP {status}): {detail}")
            }
            error => format!("Не удалось выполнить бенчмарк Ollama: {error}"),
        })?;

        read_generation(BufReader::new(response.into_reader()), &mut on_stage)
    })();
    // Keep the short-probe speed distinct from the filled-window memory.
    // The same sampler spans both requests so lazy caches are accounted for.
    let profile_fill = context_tokens.filter(|_| generation.is_ok() && !was_loaded).map(|window| {
        on_stage(Stage::Prefill);
        measure_profile_fill(&backend, window, &should_stop)
    });
    on_stage(Stage::MeasuringMemory);
    let measured_models = ollama::running_models();
    let cold_isolated = loaded.is_empty() && measured_models.as_ref().is_some_and(|models|
        models.len() == 1 && ollama::same_model(&models[0].name, &backend));
    let measured_model = measured_models.and_then(|models| {
        models.into_iter().find(|entry| ollama::same_model(&entry.name, &backend))
    });
    let (gpu_memory, system_ram) = sampler.finish();
    if resident.is_none()
        && let Err(error) = ollama::unload_profile(&backend).and_then(|()|
            ollama::wait_unloaded(|entry| ollama::same_model(&entry.name, &backend)))
    {
        eprintln!("Could not unload benchmark model {backend}: {error}");
    }
    let response = generation?;
    if response.eval_count == 0 {
        return Err("Ollama не сгенерировала токены для замера.".into());
    }
    let prompt_tokens = response.prompt_eval_count.unwrap_or_default();
    let prompt_duration = response.prompt_eval_duration.unwrap_or_default();
    let measured_context_tokens = measured_model
        .as_ref()
        .and_then(|entry| entry.context_length);
    let context_capacity = measured_context_tokens.or(context_tokens.map(u64::from));
    let token_count = prompt_tokens.saturating_add(response.eval_count);
    let occupied_tokens =
        context_capacity.map_or(token_count, |capacity| capacity.min(token_count));
    let bytes_per_token = context::cache_bytes_per_token(model);
    let uncached =
        prompt_tokens.saturating_sub(response.prompt_eval_cached_count.unwrap_or_default());
    let ms = |nanos| nanos as f64 / 1_000_000.0;
    let rate = |tokens, nanos| {
        (tokens > 0 && nanos > 0).then(|| tokens as f64 * 1_000_000_000.0 / nanos as f64)
    };
    Ok(Measurement {
        measured_at: response.created_at,
        was_loaded,
        context_tokens,
        measured_context_tokens,
        model_ram_bytes: measured_model.as_ref().and_then(ollama::Model::ram_bytes),
        model_vram_bytes: measured_model.as_ref().and_then(|entry| entry.size_vram),
        ollama_total_bytes: measured_model.as_ref().and_then(|entry| entry.size),
        model_weight_bytes,
        system_ram,
        gpu_memory,
        cold_isolated,
        profile_gpu_bytes: None,
        profile_ram_bytes: None,
        profile_fill,
        generation_slowdown_percent: None,
        profile_failure_reason: None,
        token_memory_bytes_f16: bytes_per_token
            .and_then(|bytes| bytes.checked_mul(occupied_tokens)),
        context_memory_bytes_f16: context_capacity
            .zip(bytes_per_token)
            .and_then(|(tokens, bytes)| bytes.checked_mul(tokens)),
        load_ms: ms(response.load_duration),
        total_ms: ms(response.total_duration),
        prompt_ms: ms(prompt_duration),
        generation_ms: ms(response.eval_duration),
        prompt_tokens,
        cached_prompt_tokens: response.prompt_eval_cached_count,
        generated_tokens: response.eval_count,
        prompt_tokens_per_second: rate(uncached, prompt_duration),
        generated_tokens_per_second: rate(response.eval_count, response.eval_duration),
        prompt: PROMPT.into(),
        token_limit: TOKEN_LIMIT,
        seed: SEED,
        temperature: 0.0,
    })
}

fn measure_profile_fill(backend: &str, window: u32, should_stop: impl Fn() -> bool) -> ProfileFill {
    let mut evidence = ProfileFill::default();
    let target = (window as usize).saturating_sub(176);
    let mut rows = (target / 12).max(1);
    // Ollama has no equivalent public tokenizer endpoint here. Calibrate from
    // actually reported prompt tokens; never infer a verified fill from text size.
    for attempt in 1..=6 {
        if should_stop() { evidence.error = Some(USER_STOPPED.into()); break; }
        if rows > 200_000 { evidence.error = Some("Synthetic fixture exceeds safety limit".into()); break; }
        evidence.attempts = attempt;
        let response = ollama::agent(Duration::from_secs(1800))
            .post("http://127.0.0.1:11434/api/chat")
            .send_json(json!({"model":backend,"stream":false,"think":false,"keep_alive":"5m",
                "messages":[{"role":"user","content":profile_fill_prompt(rows)}],
                "options":{"num_ctx":window,"num_predict":TOKEN_LIMIT,"seed":SEED,"temperature":0.0}}))
            .map_err(|error| error.to_string())
            .and_then(|response| response.into_json::<Value>().map_err(|error| error.to_string()));
        let response = match response {
            Ok(value) => value,
            Err(error) => { evidence.error = Some(error); break; }
        };
        evidence.input_tokens = response["prompt_eval_count"].as_u64();
        evidence.output_tokens = response["eval_count"].as_u64();
        if response["done"] != true {
            evidence.error = Some("Incomplete filled-context generation".into()); break;
        }
        if let Some((input,output)) = evidence.input_tokens.zip(evidence.output_tokens) {
            if profile_fill_verified(window,input,output) {
                evidence.verified = true;
                evidence.error = None;
                break;
            }
        }
        let Some(actual) = evidence.input_tokens.filter(|count| *count > 0) else {
            evidence.error = Some("Missing filled-context usage".into()); break;
        };
        let scaled = rows.saturating_mul(target.saturating_sub(12)) / actual as usize;
        let next = if scaled == rows {
            if actual as usize > target { rows.saturating_sub(1).max(1) } else { rows.saturating_add(1) }
        } else { scaled.max(1) };
        if next == rows { break; }
        rows = next;
    }
    if !evidence.verified && evidence.error.is_none() {
        evidence.error = Some("Could not verify at least 95% filled context with output reserve".into());
    }
    evidence
}

fn read_generation(
    reader: impl BufRead,
    mut on_stage: impl FnMut(Stage),
) -> Result<Generation, String> {
    let mut started_generating = false;
    for line in reader.lines() {
        let line = line.map_err(|error| format!("Не удалось прочитать замеры Ollama: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let chunk: Value = serde_json::from_str(&line)
            .map_err(|error| format!("Не удалось прочитать замеры Ollama: {error}"))?;
        if let Some(error) = chunk["error"].as_str() {
            return Err(format!("Ollama: {error}"));
        }
        if chunk["done"] == true {
            return serde_json::from_value(chunk)
                .map_err(|error| format!("Не удалось прочитать итоговые замеры Ollama: {error}"));
        }
        if !started_generating
            && ["response", "thinking"]
                .iter()
                .any(|field| chunk[*field].as_str().is_some_and(|text| !text.is_empty())
                    || chunk["message"][if *field == "response" { "content" } else { *field }].as_str().is_some_and(|text| !text.is_empty()))
        {
            started_generating = true;
            on_stage(Stage::Generating);
        }
    }
    Err("Ollama завершила поток без итоговых замеров.".into())
}

fn retention(resident: Option<&ollama::Model>) -> Option<Value> {
    let Some(model) = resident else {
        // Leave time to sample /api/ps before unloading the cold benchmark.
        return Some(json!("10s"));
    };
    model.remaining_keep_alive()
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn agent_usage_is_cumulative_and_missing_data_is_not_zero() {
        let mut usage = AgentUsage::default();
        usage.generation(Some(100), Some(20));
        usage.generation(Some(150), Some(30));
        assert_eq!(usage.total(), Some(300));
        assert_eq!(usage.generations, 2);
        usage.generation(None, Some(10));
        usage.generation(Some(100), Some(10));
        assert_eq!(usage.total(), None);
        assert_eq!(usage.output_tokens, Some(70));
        assert_eq!(usage.first_input_tokens, Some(100));
        assert_eq!(usage.peak_input_tokens, None);
    }

    #[test]
    fn comparison_requires_success_actual_code_mode_and_equal_context() {
        let sample = |calls, time, tokens| CodeModeSample {
            passed: true, elapsed_ms: time, observed_context_tokens: Some(4096),
            usage: Some(AgentUsage { input_tokens: Some(tokens), output_tokens: Some(10),
                code_mode_calls: calls, nested_calls: calls, ..Default::default() }), error: None,
            checks_passed:4,checks_total:4,memory:None,answer_preview:None,answer_format:None,failure_kind:None,
        };
        let mut result = CodeModeBenchmark { measured_at_unix: 1, scenario: "test".into(),
            context_tokens: 4096, context_source: None, off: Some(sample(0, 100, 100)), on: Some(sample(1, 50, 50)),
            stopped_reason: None, recommendation: None, expected_pairs:1,
            trials:vec![AgentTrial{scenario:"test".into(),repeat:1,seed:1,off:Some(sample(0,100,100)),on:Some(sample(1,50,50))}], model_digest:None, ollama_version:None,scenario_recommendations:BTreeMap::new(),long_context:None,long_context_skip_reason:None,long_context_profile:Vec::new(),environment:None,review_samples:Vec::new() };
        assert_eq!(result.recommend().as_deref(), Some("on"));
        result.on.as_mut().unwrap().usage.as_mut().unwrap().code_mode_calls = 0;
        assert_eq!(result.recommend(), None);
        result.on.as_mut().unwrap().usage.as_mut().unwrap().code_mode_calls = 1;
        result.on.as_mut().unwrap().observed_context_tokens = Some(8192);
        assert_eq!(result.recommend(), None);
        result.on.as_mut().unwrap().observed_context_tokens = Some(4096);
        result.on.as_mut().unwrap().passed = false;
        assert_eq!(result.recommend(), None);
    }

    #[test]
    fn scenario_recommendation_survives_other_wrong_tasks_but_requires_actual_use_and_consistent_wins() {
        let sample = |calls, ms, tokens| CodeModeSample {
            passed:true,elapsed_ms:ms,observed_context_tokens:Some(16384),
            usage:Some(AgentUsage{input_tokens:Some(tokens),output_tokens:Some(10),code_mode_calls:calls,nested_calls:calls,..Default::default()}),
            error:None,checks_passed:4,checks_total:4,memory:None,answer_preview:None,answer_format:None,failure_kind:None,
        };
        let make_trial = |repeat| AgentTrial {scenario:"file_filter".into(),repeat,seed:tasks::seed(repeat,0),
            off:Some(sample(0,100,100)),on:Some(sample(1,50,50))};
        let mut report = CodeModeBenchmark {measured_at_unix:1,scenario:tasks::SUITE.into(),context_tokens:16384,context_source:Some("auto_solo".into()),
            off:None,on:None,stopped_reason:None,recommendation:None,expected_pairs:10,
            trials:vec![make_trial(1),make_trial(2)],model_digest:None,ollama_version:None,
            scenario_recommendations:BTreeMap::new(),long_context:None,long_context_skip_reason:None,long_context_profile:Vec::new(),environment:None,review_samples:Vec::new()};
        report.aggregate();
        assert!(report.recommend().is_none());
        assert_eq!(report.recommend_scenarios().get("file_filter").map(String::as_str),Some("on"));
        report.trials[1].on.as_mut().unwrap().usage.as_mut().unwrap().nested_calls=0;
        assert!(report.recommend_scenarios().is_empty());
        report.trials[1]=make_trial(2);
        report.trials[1].on.as_mut().unwrap().elapsed_ms=200;
        assert!(report.recommend_scenarios().is_empty());
        report.trials[1]=make_trial(2);
        report.trials[1].on.as_mut().unwrap().usage.as_mut().unwrap().tool_errors=1;
        assert!(report.recommend_scenarios().is_empty());
        report.trials[1]=make_trial(2);
        report.trials[1].on.as_mut().unwrap().passed=false;
        assert!(report.recommend_scenarios().is_empty());
    }

    #[test]
    fn aggregate_rejects_incomplete_and_unknown_usage() {
        let one=CodeModeSample{passed:true,elapsed_ms:1,observed_context_tokens:Some(4096),usage:Some(AgentUsage{input_tokens:Some(3),output_tokens:Some(2),..Default::default()}),error:None,checks_passed:4,checks_total:4,memory:None,answer_preview:None,answer_format:None,failure_kind:None};
        let mut two=one.clone();two.usage=None;
        let partial=aggregate_samples([&one,&two].into_iter(),3).unwrap();
        assert!(!partial.passed);assert_eq!(partial.checks_passed,8);assert!(partial.usage.is_none());
        let full=aggregate_samples([&one,&one].into_iter(),2).unwrap();
        assert!(full.passed);assert_eq!(full.usage.unwrap().total(),Some(10));
    }

    #[test]
    fn capabilities_distinguish_successful_fixture_from_verified_mode() {
        let sample=|passed,mode,context|json!({"passed":passed,"elapsed_ms":100,"observed_context_tokens":context,
            "usage":{"code_mode_calls":mode,"nested_calls":mode},"error":null});
        let report:CodeModeBenchmark=serde_json::from_value(json!({
            "scenario":"agent_suite_v4","measured_at_unix":1,"context_tokens":4096,
            "off":null,"on":null,"stopped_reason":"partial","recommendation":null,
            "trials":[{"scenario":"implement","repeat":1,"seed":1,"off":sample(true,0,4096),"on":sample(true,0,4096)},
                {"scenario":"implement","repeat":2,"seed":2,"off":sample(false,0,4096),"on":sample(true,1,8192)}]
        })).unwrap();
        let capabilities=report.capabilities();
        let row=&capabilities["scenarios"]["implement"];
        assert_eq!(row["off"]["attempted"],2);
        assert_eq!(row["off"]["verified_passed"],1);
        assert_eq!(row["on"]["passed"],2);
        assert_eq!(row["on"]["verified_passed"],0);
        assert!(row["on"]["verified_success_median_ms"].is_null());
        assert_eq!(capabilities["scenarios"]["bug_fix"]["off"]["attempted"],0);
    }

    #[test]
    fn old_record_has_no_comparison_and_saving_does_not_toggle_preference() {
        let old: Record = serde_json::from_value(json!({"code_mode":true})).unwrap();
        assert!(old.code_mode && old.code_mode_benchmark.is_none());
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(Some(dir.path().join("benchmarks.json")));
        store.set_code_mode("model".into(), true).unwrap();
        store.save_code_mode_benchmark("model".into(), CodeModeBenchmark {
            measured_at_unix: 1, scenario: "test".into(), context_tokens: 4096, context_source: None,
            off: None, on: None, stopped_reason: Some("stopped".into()), recommendation: None,
            expected_pairs:10,trials:vec![],model_digest:None,ollama_version:None,scenario_recommendations:BTreeMap::new(),long_context:None,long_context_skip_reason:None,long_context_profile:Vec::new(),environment:None,review_samples:Vec::new(),
        }).unwrap();
        let record = store.get("model").unwrap();
        assert!(record.code_mode);
        assert!(record.code_mode_benchmark.unwrap().on.is_none());
    }

    #[test]
    fn shared_analysis_is_revision_bound_and_does_not_change_model_description() {
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(Some(dir.path().join("benchmarks.json")));
        let revision=store.benchmark_analysis().unwrap()["current_revision"].as_str().unwrap().to_owned();
        assert!(store.save_benchmark_analysis("Notes".into(),revision.clone()).unwrap());
        assert_eq!(store.benchmark_analysis().unwrap()["stale"],false);
        store.save_pi_check("model".into(),Ok(true)).unwrap();
        let analysis=store.benchmark_analysis().unwrap();
        assert_eq!(analysis["markdown"],"Notes");
        assert_eq!(analysis["stale"],true);
        assert!(!store.save_benchmark_analysis("Old".into(),revision).unwrap());
        let current=analysis["current_revision"].as_str().unwrap().to_owned();
        assert!(store.save_benchmark_analysis("Updated".into(),current).unwrap());
        assert_eq!(store.benchmark_analysis().unwrap()["stale"],false);
    }

    #[test]
    fn combined_analysis_is_independent_and_tracks_both_stores() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("benchmarks.json");
        let ollama = Store::new(Some(path.clone()));
        let rs = Store::for_rustingstrata(Some(&path));
        ollama.save_pi_check("local".into(), Ok(true)).unwrap();
        rs.save_pi_check("rustingstrata::local".into(), Ok(true)).unwrap();
        let revision = ollama.combined_analysis(&rs).unwrap()["current_revision"].as_str().unwrap().to_owned();
        assert!(ollama.save_combined_analysis(&rs, "Both".into(), revision.clone()).unwrap());
        assert_eq!(ollama.benchmark_analysis().unwrap()["markdown"], "");
        assert_eq!(rs.benchmark_analysis().unwrap()["markdown"], "");
        let ollama_export=ollama.benchmark_export().unwrap();
        let rs_export=rs.benchmark_export().unwrap();
        assert_eq!(ollama_export["models"].as_object().unwrap().len(),1);
        assert!(ollama_export["models"].get("local").is_some());
        assert_eq!(rs_export["models"].as_object().unwrap().len(),1);
        assert!(rs_export["models"].get("rustingstrata::local").is_some());
        assert_ne!(ollama.path,rs.path);
        rs.save_pi_check("rustingstrata::local".into(), Ok(false)).unwrap();
        assert_eq!(ollama.combined_analysis(&rs).unwrap()["stale"], true);
        assert!(!ollama.save_combined_analysis(&rs, "Old".into(), revision).unwrap());
    }

    #[test]
    fn windows_follow_model_ceiling() {
        assert_eq!(profile_windows(20_000), vec![4096,8192,16384,20_000]);
        assert_eq!(profile_windows(2048), vec![2048]);
        assert!(profile_windows(0).is_empty());
    }

    fn point(tokens: u32, peak: u64, reported_total: u64, reported_gpu: u64) -> Measurement {
        let gib = 1u64 << 30;
        serde_json::from_value(json!({
            "measured_at":"test","was_loaded":false,"cold_isolated":true,
            "context_tokens":tokens,"measured_context_tokens":tokens,
            "ollama_total_bytes":reported_total,"model_vram_bytes":reported_gpu,
            "profile_fill":{"input_tokens":tokens-176,"output_tokens":128,"attempts":1,"verified":true},
            "system_ram":{"total_bytes":16*gib,"baseline_bytes":4*gib,
                "sampled_peak_bytes":5*gib,"final_bytes":5*gib,"samples":3},
            "generated_tokens_per_second":50.0,
            "gpu_memory":[{"uuid":"gpu","name":"GPU","total_bytes":12*gib,"baseline_bytes":gib,
                "sampled_peak_bytes":peak+gib,"final_bytes":peak+gib,"samples":3}],
            "load_ms":1000,"total_ms":2000,"prompt_ms":200,"generation_ms":800,"prompt_tokens":20,
            "generated_tokens":128,"prompt":"test","token_limit":128,"seed":42,"temperature":0
        })).unwrap()
    }

    #[test]
    fn v5_rejects_unverified_near_full_window() {
        let gib = 1u64 << 30;
        let mut measured = point(4096, 9*gib, 8*gib, 8*gib);
        measured.profile_fill = Some(ProfileFill { input_tokens: Some(200), output_tokens: Some(128), ..Default::default() });
        assert!(measured.verified_gpu_bytes(8*gib).is_none());
        assert!(profile_fill_verified(4096, 3920, 128));
        assert!(!profile_fill_verified(4096, 200, 128));
    }

    #[test]
    fn profile_average_uses_only_cold_points_of_this_run() {
        let gib = 1u64 << 30;
        let mut first = point(4096, 9*gib, gib, gib);
        first.load_ms = 1000.0;
        let mut second = point(8192, 9*gib, gib, gib);
        second.load_ms = 3000.0;
        let mut warm = point(16384, 9*gib, gib, gib);
        warm.was_loaded = true;
        warm.load_ms = 5.0;
        let mut profile = MemoryProfile {
            identity: ProfileIdentity { digest: "model".into(), ollama_version: "version".into(),
                gpu_uuid: "gpu".into(), driver_version: "driver".into(), gpu_total_bytes: 12*gib,
                environment: BTreeMap::new() },
            points: vec![first, second, warm],
            stopped_reason: Some(USER_STOPPED.into()),
        };
        let average = profile.average_launch().unwrap();
        assert_eq!(average.samples, 2);
        assert_eq!(average.mean_ms, 2000.0);
        profile.points.clear();
        assert!(profile.average_launch().is_none());
    }

    #[test]
    fn profile_failure_reason_explains_rejected_points() {
        let gib = 1u64 << 30;
        let mut measured = point(4096, 9*gib, gib, gib);
        measured.model_weight_bytes = Some(8*gib);
        measured.profile_gpu_bytes = measured.verified_gpu_bytes(8*gib);
        assert!(measured.failure_reason().is_none());
        measured.generation_slowdown_percent = Some(40);
        assert!(measured.failure_reason().unwrap().contains("40%"));
        measured.generation_slowdown_percent = None;
        measured.profile_gpu_bytes = None;
        measured.measured_context_tokens = Some(2048);
        assert!(measured.failure_reason().unwrap().contains("контекст"));
    }

    #[test]
    fn physical_delta_disambiguates_underreported_vram_and_partial_offload() {
        let gib = 1u64 << 30;
        assert_eq!(point(4096, 9*gib, gib, gib).verified_gpu_bytes(8*gib), Some(9*gib));
        assert!(point(4096, gib, gib, gib).verified_gpu_bytes(8*gib).is_none());
        assert!(point(4096, 9*gib, 10*gib, 6*gib).verified_gpu_bytes(8*gib).is_none());
        let mut warm = point(4096, 9*gib, gib, gib);
        warm.cold_isolated = false;
        assert!(warm.verified_gpu_bytes(8*gib).is_none());
    }

    #[test]
    fn measured_auto_never_extrapolates_or_uses_unverified_point() {
        let gib = 1u64 << 30;
        let profile = MemoryProfile {
            identity: ProfileIdentity { digest:"model".into(),ollama_version:"version".into(),
                gpu_uuid:"gpu".into(),driver_version:"driver".into(),gpu_total_bytes:12*gib,
                environment:BTreeMap::new() },
            points:vec![point(4096,8*gib,gib,gib),point(8192,9*gib,gib,gib),
                point(16384,11*gib,12*gib,7*gib)],
            stopped_reason:None,
        };
        let fit = |gpu,ram,maximum,hybrid| profile.fit_resources(gpu,ram,8*gib,maximum,hybrid,|_,v,r|(v,r));
        assert_eq!(fit(10*gib,gib,65536,false),Some(8192));
        assert_eq!(fit(12*gib,gib,4096,false),Some(4096));
        assert_eq!(fit(8*gib,gib,65536,false),Some(4096));
        assert_eq!(fit(8*gib-1,gib,65536,false),None);
        assert_eq!(fit(12*gib,gib-1,65536,true),None);
        // The hybrid window needs five GiB of RAM, independently of its GPU budget.
        assert_eq!(fit(12*gib,5*gib,65536,true),Some(16384));
        assert_eq!(fit(12*gib,5*gib-1,65536,true),Some(8192));
        assert_eq!(fit(12*gib,5*gib,65536,false),Some(8192));
        // A measured peak already includes compute; a second 10% reserve
        // would make this usable window look too large.
        assert_eq!(fit(context::gpu_budget(9*gib+(256<<20),1),gib,65536,false),Some(8192));
    }

    #[test]
    fn measured_auto_skips_large_generation_slowdowns_even_with_vram_to_spare() {
        let gib = 1u64 << 30;
        let weights = 8 * gib;
        let measured = |tokens, rate, generated| {
            let mut point = point(tokens, 9 * gib, gib, gib);
            point.profile_gpu_bytes = point.verified_gpu_bytes(weights);
            point.generated_tokens_per_second = Some(rate);
            point.generated_tokens = generated;
            point
        };
        let mut profile = MemoryProfile {
            identity: ProfileIdentity {
                digest: "model".into(), ollama_version: "version".into(), gpu_uuid: "gpu".into(),
                driver_version: "driver".into(), gpu_total_bytes: 12 * gib, environment: BTreeMap::new(),
            },
            points: vec![
                measured(4_096, 79.7, 128),
                measured(65_536, 240.0, 12), // Too short to establish the baseline.
                measured(131_072, 75.2, 128),
                measured(262_144, 32.9, 128),
            ],
            stopped_reason: None,
        };
        assert_eq!(profile.fit_resources(11*gib,gib,weights,262_144,false,|_,v,r|(v,r)),Some(131_072));
        profile.annotate_generation_slowdowns();
        assert_eq!(profile.points[2].generation_slowdown_percent, None);
        assert_eq!(profile.points[3].generation_slowdown_percent, Some(59));

        profile.points[3].generated_tokens_per_second = Some(74.0);
        assert_eq!(profile.fit_resources(11*gib,gib,weights,262_144,false,|_,v,r|(v,r)),Some(262_144));
    }
}

#[cfg(test)]
mod provider_profile_tests {
    use super::*;
    fn point(tokens: u32, bytes: Option<u64>, rate: f64) -> ProviderPoint {
        let sample = ProviderPerformance {
            measured_at_unix: 1, context_tokens: tokens, elapsed_ms: 100,
            preparation_ms: Some(100), reused_model: Some(false), input_tokens: u64::from(tokens-176),
            cached_input_tokens: Some(0), output_tokens: 128, prefill_ms: None,
            generation_ms: None, prefill_tokens_per_second: None,
            generation_tokens_per_second: Some(rate),
            memory: AgentMemory { gpu_peak_delta_bytes: bytes, ram_peak_delta_bytes: Some(100) },
        };
        let mut probe=sample.clone();
        probe.input_tokens=32;
        ProviderPoint { speed_probe: Some(probe), sample, verified_gpu_bytes: bytes, resident_gpu_bytes: bytes, available_gpu_bytes: Some(1000), full_gpu_verified:Some(true) }
    }
    #[test]
    fn largest_measured_window_excludes_slow_and_unverified_points() {
        let profile = ProviderProfile { identity: "test".into(), protocol: None, stopped_reason: None,
            points: vec![point(4096, Some(100), 20.0), point(8192, Some(200), 18.0),
                point(16384, Some(300), 10.0), point(32768, None, 21.0)] };
        assert_eq!(profile.fit_resources(1000,100,true,|_,v,r|(v,r)),Some(8192));
        assert_eq!(profile.fit_resources(150,100,true,|_,v,r|(v,r)),Some(4096));
        assert_eq!(profile.fit_resources(99,100,true,|_,v,r|(v,r)),None);
        assert_eq!(profile.fit_resources(1000,99,true,|_,v,r|(v,r)),None);
        assert_eq!(profile.slowdown(&profile.points[2]), Some(50));
    }
    #[test]
    fn speed_approval_is_independent_of_resource_fit() {
        let mut p=point(4096,Some(500),50.0);
        p.sample.input_tokens=3920;
        p.sample.memory.ram_peak_delta_bytes=Some(300);
        p.full_gpu_verified=Some(false);
        let profile=ProviderProfile{identity:"x".into(),protocol:Some("hybrid_v1".into()),points:vec![p],stopped_reason:None};
        let p=&profile.points[0];
        assert_eq!(p.comparable_generation_rate(),Some(50.0));
        assert_eq!(profile.slowdown(p),None);
        assert_eq!(profile.fit_resources(500,300,true,|_,v,r|(v,r)),Some(4096));
        assert_eq!(profile.fit_resources(500,299,true,|_,v,r|(v,r)),None);
        assert_eq!(profile.fit_resources(500,300,false,|_,v,r|(v,r)),None);
        assert_eq!(profile.fit_resources(500,300,true,|_,v,r|(v+1,r)),None);
    }
    #[test]
    fn shared_profile_search_refines_without_retesting_or_extrapolating() {
        let mut search = ProfileSearch::new(32768);
        assert_eq!(search.next(), Some(4096));
        search.record(4096, true);
        assert_eq!(search.next(), Some(8192));
        search.record(8192, false);
        assert_eq!(search.next(), Some(6144));
        search.record(6144, true);
        assert_eq!(search.next(), None);

        let mut search = ProfileSearch::new(4096);
        assert_eq!(search.next(), Some(4096));
        search.set_remaining_ceiling(10000, 4096);
        search.record(4096, true);
        assert_eq!(search.next(), Some(8192));
        search.record(8192, true);
        assert_eq!(search.next(), Some(10000));
        search.record(10000, true);
        assert_eq!(search.next(), None);

        let mut search = ProfileSearch::new(65536);
        assert_eq!(search.next(), Some(4096));
        search.record(4096, false);
        assert_eq!(search.next(), None);
    }

    #[test]
    fn shared_fit_respects_both_budgets_and_runtime_rejection() {
        let points = [(4096, 10, 5), (8192, 20, 6), (16384, 15, 11)];
        assert_eq!(fit_measured_windows(points.into_iter(), 20, 10, |_,v,r|(v,r)), Some(8192));
        assert_eq!(fit_measured_windows(points.into_iter(), 20, 10, |t,v,r| if t == 8192 {(u64::MAX,r)} else {(v,r)}), Some(4096));
        assert_eq!(fit_measured_windows(points.into_iter(), u64::MAX, u64::MAX, |_,_,_| (u64::MAX, 0)), None);
    }

    #[test]
    fn loaded_window_speed_is_not_used_as_short_probe() {
        let mut measured = point(8192, Some(200), 5.0);
        measured.speed_probe.as_mut().unwrap().generation_tokens_per_second = Some(49.0);
        let profile = ProviderProfile { identity: "test".into(), protocol: None, stopped_reason: None,
            points: vec![point(4096, Some(100), 50.0), measured] };
        assert_eq!(profile.fit_resources(1000,100,true,|_,v,r|(v,r)),Some(8192));
        let mut legacy = point(16384, Some(300), 50.0);
        legacy.speed_probe = None;
        assert!(legacy.comparable_generation_rate().is_none());
    }
}

#[cfg(test)]
mod strata_calibration_revision_tests {
    use super::*;
    #[test]
    fn calibration_revision_changes_only_profile_identity_options() {
        let mut record = Record::default();
        record.strata_load_options.insert("kv".into(), json!("q4"));
        assert_eq!(record.strata_profile_options(), record.strata_load_options);
        record.strata_calibration_revision = 1;
        assert_eq!(record.strata_profile_options()["__lyra_calibration_revision"], 1);
        assert!(!record.strata_load_options.contains_key("__lyra_calibration_revision"));
    }
}
