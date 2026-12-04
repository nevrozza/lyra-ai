//! Synthetic long-prompt diagnostics, not a project/agent inference path.
//! Use provider timing counters and calibrate with observed input tokens.
use super::{tasks, AgentMemory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

pub(crate) const MAX_ATTEMPTS: usize=3;
// Bound synthetic fixture allocation (not the configured model context).
const MAX_ROWS:u32=100_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Point {
    pub target_percent:u32,
    pub requested_context:u32,
    pub target_input_tokens:u64,
    pub observed_context:Option<u64>,
    pub input_tokens:Option<u64>,
    pub cached_input_tokens:Option<u64>,
    pub output_tokens:Option<u64>,
    pub actual_percent:Option<f64>,
    pub fill_verified:bool,
    pub cold_isolated:bool,
    pub attempts:usize,
    pub rows:u32,
    pub output_limit:u32,
    pub thinking:Option<crate::ollama::Think>,
    pub thinking_chars:Option<usize>,
    pub stop_reason:Option<String>,
    pub timeout_seconds:u64,
    pub checks_passed:Option<u32>,
    pub checks_total:u32,
    pub passed:bool,
    pub elapsed_ms:u64,
    pub load_ms:Option<f64>,
    pub prefill_ms:Option<f64>,
    pub generation_ms:Option<f64>,
    pub prefill_tokens_per_second:Option<f64>,
    pub generation_tokens_per_second:Option<f64>,
    pub memory:Option<AgentMemory>,
    pub answer_preview:Option<String>,
    pub answer_format:Option<String>,
    pub failure_kind:Option<String>,
    pub error:Option<String>,
}

/// Native inference report, independent of Pi or agent tool results.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub protocol: String,
    pub measured_at_unix: u64,
    pub context_tokens: u32,
    pub context_source: String,
    pub points: Vec<Point>,
    pub stopped_reason: Option<String>,
}

impl Point {
    pub(crate) fn new(window:u32,percent:u32,rows:u32,attempt:usize)->Self {
        let target=u64::from(window)*u64::from(percent)/100;
        let reserve=u64::from(window).saturating_sub(target.saturating_add(tolerance(window)));
        Self{target_percent:percent,requested_context:window,target_input_tokens:target,
            attempts:attempt,rows,output_limit:reserve as u32,timeout_seconds:request_timeout(target),checks_total:4,..Default::default()}
    }

    pub(crate) fn scorecard(&self)->Value {
        let mut value=serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(map)=value.as_object_mut(){map.remove("answer_preview");}
        value
    }

    pub(crate) fn needs_calibration(&self)->bool {
        self.cold_isolated && self.observed_context==Some(u64::from(self.requested_context))
            && self.input_tokens.is_some_and(|n|n>0) && !self.fill_verified
    }

    fn fail(&mut self,kind:&str,error:impl Into<String>){
        self.failure_kind=Some(kind.into());self.error=Some(error.into());
    }

    pub(crate) fn apply_openai_result(&mut self, fixture: &tasks::Fixture, result: Result<Value, String>) {
        let response = match result {
            Ok(response) => response,
            Err(error) => { self.fail("runtime_error", error); return; }
        };
        let usage = &response["usage"];
        let timings = &response["timings"];
        let choice = &response["choices"][0];
        self.input_tokens = usage["prompt_tokens"].as_u64();
        self.cached_input_tokens = usage["prompt_tokens_details"]["cached_tokens"].as_u64()
            .or_else(|| timings["cache_n"].as_u64());
        self.output_tokens = usage["completion_tokens"].as_u64();
        self.actual_percent = self.input_tokens.map(|n| n as f64 * 100.0 / f64::from(self.requested_context));
        self.prefill_ms = timings["prompt_ms"].as_f64();
        self.generation_ms = timings["predicted_ms"].as_f64();
        self.prefill_tokens_per_second = timings["prompt_per_second"].as_f64();
        self.generation_tokens_per_second = timings["predicted_per_second"].as_f64();
        self.stop_reason = choice["finish_reason"].as_str().map(str::to_owned);
        self.thinking_chars = choice["message"]["reasoning_content"].as_str().map(|text| text.chars().count());
        let answer = choice["message"]["content"].as_str().unwrap_or_default();
        self.answer_preview = Some(answer[..answer.floor_char_boundary(8192)].to_owned());
        let verification = fixture.evaluate(answer);
        self.checks_passed = Some(verification.passed);
        self.answer_format = verification.format.map(|format| match format {
            tasks::AnswerFormat::Json => "json".into(),
            tasks::AnswerFormat::FencedJson => "fenced_json".into(),
        });
        self.fill_verified = self.observed_context == Some(u64::from(self.requested_context))
            && self.input_tokens.is_some_and(|count| fill_matches(self.requested_context, self.target_input_tokens, count, self.output_limit));
        if self.observed_context != Some(u64::from(self.requested_context)) {
            self.fail("context_mismatch", "Observed window differs from requested window");
        } else if !self.fill_verified {
            self.fail("fill_mismatch", "Measured input is outside the requested fill band or output reserve");
        } else if self.stop_reason.as_deref() == Some("length") {
            self.fail("output_limit", "Output reserve exhausted; retrieval quality not established");
        } else if self.stop_reason.as_deref() != Some("stop") {
            self.fail("incomplete", "Generation did not finish normally");
        } else if let Some(reason) = verification.failure {
            self.fail(reason, format!("Checks: {}/4", verification.passed));
        } else {
            self.passed = true;
        }
    }
}

// A tolerance of two percentage points of the actual requested window.
// No claim of an exact percentage from text length or estimated token count.
fn tolerance(window:u32)->u64{(u64::from(window)*2/100).max(1)}
// Prefill of a genuinely long prompt can take far longer than a short agent request.
// Bound the wait explicitly; cancellation takes effect at the safe attempt boundary.
fn request_timeout(target:u64)->u64{(300+target/256).min(900)}

pub(crate) fn initial_rows(target:u64,previous:Option<(u32,u64)>)->u32 {
    match previous.filter(|(rows,tokens)|*rows>0&&*tokens>0) {
        Some((rows,tokens))=>scale_rows(rows,tokens,target),
        None=>(target/32).clamp(8,u64::from(MAX_ROWS)) as u32,
    }
}
pub(crate) fn scale_rows(rows:u32,actual:u64,target:u64)->u32{
    if actual==0{return rows;}
    (u64::from(rows).saturating_mul(target)/actual).clamp(8,u64::from(MAX_ROWS)) as u32
}
fn fill_matches(window:u32,target:u64,input:u64,output_limit:u32)->bool{
    input.abs_diff(target)<=tolerance(window)
        && input.saturating_add(u64::from(output_limit))<=u64::from(window)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn targets_are_relative_and_near_boundary_keeps_output_reserve(){
        let p=Point::new(212992,90,100,1);
        assert_eq!(p.target_input_tokens,191692);
        assert_eq!(p.output_limit,17041);
        assert_eq!(p.timeout_seconds,900);
        assert_eq!(request_timeout(4096),316);
        assert!(fill_matches(212992,p.target_input_tokens,191692,p.output_limit));
        assert!(!fill_matches(212992,p.target_input_tokens,150000,512));
        let small=Point::new(2048,90,8,1);
        assert!(small.output_limit<512);
        assert!(!fill_matches(2048,1843,2000,small.output_limit));
        assert_eq!(Point::new(65536,25,100,1).target_input_tokens,16384);
    }
    #[test]
    fn calibration_scales_using_actual_not_estimated_tokens(){
        assert_eq!(scale_rows(100,2500,5000),200);
        assert_eq!(initial_rows(7500,Some((100,2500))),300);
        assert_eq!(scale_rows(100,5000,2500),50);
        assert_eq!(scale_rows(100,0,2500),100);
        assert_eq!(scale_rows(100,1,u64::MAX),MAX_ROWS);
    }
    #[test]
    fn old_point_and_scorecard_do_not_invent_metrics(){
        let point:Point=serde_json::from_value(json!({"target_percent":25})).unwrap();
        assert!(point.input_tokens.is_none()&&!point.fill_verified&&!point.passed);
        assert!(point.scorecard().get("answer_preview").is_none());
    }

    #[test]
    fn compatible_retrieval_verifies_context_and_reports_cache_without_claiming_cold_start() {
        let fixture = tasks::Fixture::long(tasks::seed(1, 5), 60);
        let values: Vec<_> = fixture.prompt.lines().filter_map(|line| line.strip_prefix("TARGET=")).collect();
        let response = json!({
            "usage": {"prompt_tokens": 2048, "completion_tokens": 29},
            "timings": {"cache_n": 12, "predicted_per_second": 61.5},
            "choices": [{"finish_reason": "stop", "message": {"content": json!(values).to_string()}}]
        });
        let mut point = Point::new(8192, 25, 60, 1);
        point.observed_context = Some(8192);
        point.apply_openai_result(&fixture, Ok(response.clone()));
        assert!(point.fill_verified && point.passed && !point.cold_isolated);
        assert_eq!(point.cached_input_tokens, Some(12));
        assert_eq!(point.generation_tokens_per_second, Some(61.5));

        let mut mismatched = Point::new(8192, 25, 60, 1);
        mismatched.observed_context = Some(4096);
        mismatched.apply_openai_result(&fixture, Ok(response));
        assert_eq!(mismatched.failure_kind.as_deref(), Some("context_mismatch"));
        assert!(!mismatched.fill_verified);
    }
}
