//! Conservative production prefill watchdog for Lyra-managed RustingStrata.
//! Only completed, attributable requests are samples. Logs are local numeric
//! telemetry, never forwarded as model output or copied into chat history.
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

const MAX_LOG: u64 = 256 * 1024;
const MAX_CONFIGS: usize = 32;
const HISTORY: usize = 8;
const MIN_SAMPLES: usize = 3;
const COOLDOWN: Duration = Duration::from_secs(300);
const ATTEMPT_WINDOW: Duration = Duration::from_secs(1800);
const MAX_ATTEMPTS: usize = 2;
const PENDING_LIFETIME: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug)]
pub(in crate::server) struct Sample {
    pub prompt: u32,
    pub cached: u32,
    pub prefill: f64,
    pub decode: f64,
}
impl Sample {
    fn bucket(self) -> Option<(u32,u32)> {
        let fresh = self.prompt.checked_sub(self.cached)?;
        if fresh < 2048 || self.prompt > 1_048_576 { return None; }
        Some((fresh.ilog2(), if self.cached < 1024 { 0 } else { self.cached.ilog2() }))
    }
}

pub(in crate::server) struct Probe {
    file: File,
    offset: u64,
    model: String,
}
impl Probe {
    pub(in crate::server) fn open(path: &Path, model: &str) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let offset = file.seek(SeekFrom::End(0)).ok()?;
        Some(Self { file, offset, model: model.to_owned() })
    }
    fn read_complete(&self) -> Option<String> {
        let len = self.file.metadata().ok()?.len();
        if len.checked_sub(self.offset)? > MAX_LOG { return None; }
        let mut bytes = Vec::new();
        (&self.file).take(MAX_LOG + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_LOG { return None; }
        let text = std::str::from_utf8(&bytes).ok()?;
        // Never accept a partially written final log record.
        let (complete, _) = text.rsplit_once('\n')?;
        Some(complete.to_owned())
    }
    pub(in crate::server) fn finish(self) -> Option<Sample> {
        parse(&self.read_complete()?, &self.model)
    }
    pub(in crate::server) fn inference_error(self) -> Option<String> {
        parse_inference_error(&self.read_complete()?, &self.model)
    }
    pub(in crate::server) fn warmup_error(self) -> Option<String> {
        parse_warmup_error(&self.read_complete()?, &self.model)
    }
}
fn request_identity(line: &str) -> Option<(&str,u32)> {
    let (_, rest) = line.split_once(" model=")?;
    let (model, rest) = rest.split_once(" prompt=")?;
    let (prompt, _) = rest.split_once(" tok")?;
    Some((model, prompt.parse().ok()?))
}
// Forward only a bounded, typed diagnostic from the exact failed request.
// Never expose arbitrary engine logs, credentials, paths or model output.
fn parse_inference_error(text: &str, model: &str) -> Option<String> {
    let mut request = None;
    let mut failed = false;
    let mut diagnostic = None;
    for raw in text.lines() {
        let Some((_, line)) = raw.split_once("] ") else { continue };
        if line.starts_with("request: POST ") {
            if request.is_some() || !line.starts_with("request: POST /v1/chat/completions ") { return None; }
            let (id, prompt) = request_identity(line)?;
            if id != model { return None; }
            request = Some(prompt);
        } else if line.starts_with("done: ") {
            if failed { return None; }
            let (id, prompt) = request_identity(line)?;
            if id != model || request != Some(prompt) || !line.ends_with("finish=error") { return None; }
            failed = true;
        } else if let Some(rest) = line.strip_prefix("request ") {
            let (number, message) = rest.split_once(": ")?;
            let _: u64 = number.parse().ok()?;
            if !failed || diagnostic.is_some() { return None; }
            diagnostic = Some(vram_error(message, "Ошибка генерации")?);
        }
    }
    if failed { diagnostic } else { None }
}
fn vram_error(message: &str, phase: &str) -> Option<String> {
    let rest = message.strip_prefix("out of memory: ")?;
    let (requested, rest) = rest.split_once(" MiB requested with ")?;
    let (free, rest) = rest.split_once(" MiB of VRAM free would cut into the ")?;
    let margin = rest.strip_suffix(" MiB --vram-margin")?;
    let requested: u64 = requested.parse().ok()?;
    let free: u64 = free.parse().ok()?;
    let margin: u64 = margin.parse().ok()?;
    Some(format!("RustingStrata: {phase}: недостаточно видеопамяти (VRAM). Запрошено {requested} МиБ, свободно {free} МиБ, обязательный резерв {margin} МиБ. Попробуйте уменьшить чанк prefill или контекст, закрыть другие приложения либо увеличить резерв VRAM перед перезагрузкой модели."))
}

// A load may report success even after its warm-up failed. Match only a
// single load of the requested model inside this operation's log interval.
// The subsequent timing and loaded records do not erase the failure.
fn parse_warmup_error(text: &str, model: &str) -> Option<String> {
    let mut loading = false;
    let mut loaded = false;
    let mut diagnostic = None;
    for raw in text.lines() {
        let Some((_, line)) = raw.split_once("] ") else { continue };
        if let Some(path) = line.strip_prefix("loading ") {
            let filename = path.rsplit(['/', '\\']).next()?;
            let stem = filename.strip_suffix(".gguf")?;
            if loading || !super::strata_stem_matches(stem, model) { return None; }
            loading = true;
        } else if let Some(id) = line.strip_prefix("loaded ") {
            if !loading || loaded || id != model { return None; }
            loaded = true;
        } else if let Some(message) = line.strip_prefix("warm-up: ") {
            if !loading || loaded { return None; }
            if message.starts_with("out of memory: ") {
                if diagnostic.is_some() { return None; }
                diagnostic = Some(vram_error(message, "Ошибка прогрева модели")?);
            }
        } else if line.starts_with("request: POST /v1/chat/completions ") || line.starts_with("unloaded ") {
            return None;
        }
    }
    if loading { diagnostic } else { None }
}
fn rate(line: &str, marker: &str) -> Option<f64> {
    let (_, rest) = line.split_once(marker)?;
    let (value, _) = rest.split_once(" tok/s")?;
    let value: f64 = value.parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}
fn parse(text: &str, model: &str) -> Option<Sample> {
    let mut request = None;
    let mut sample = None;
    for line in text.lines() {
        let Some((_, line)) = line.split_once("] ") else { continue };
        if line.starts_with("request: POST ") {
            // Any other submission in the same interval makes attribution
            // ambiguous (including an external local RS client).
            if request.is_some() || !line.starts_with("request: POST /v1/chat/completions ") { return None; }
            let (id, prompt) = request_identity(line)?;
            if id != model { return None; }
            request = Some(prompt);
        } else if line.starts_with("done: ") {
            if sample.is_some() { return None; }
            let (id, prompt) = request_identity(line)?;
            if id != model || request != Some(prompt) { return None; }
            let (_, rest) = line.split_once(" tok (")?;
            let (cached, rest) = rest.split_once(" cached) -> ")?;
            let cached: u32 = cached.parse().ok()?;
            if cached > prompt { return None; }
            let (output, _) = rest.split_once(" tok in ")?;
            if output.parse::<u32>().ok()? == 0 { return None; }
            if !matches!(line.rsplit_once("finish=").map(|(_, v)| v), Some("stop"|"length"|"tool_calls")) { return None; }
            sample = Some(Sample { prompt, cached, prefill: rate(line, ", prefill ")?,
                decode: rate(line, ", decode ")? });
        }
    }
    sample
}

#[derive(Clone, Copy, Debug)]
pub(in crate::server) struct Incident {
    pub observed: Sample,
    pub baseline: f64,
    at: Instant,
}
#[derive(Clone, Copy, Debug)]
pub(in crate::server) enum Observation {
    Degraded(Incident),
    Verified(Incident),
    StillSlow(Incident),
}
#[derive(Default)]
struct Series {
    normal: VecDeque<f64>,
    slow: usize,
}
#[derive(Default)]
struct Config {
    buckets: HashMap<(u32,u32), Series>,
    pending: Option<Incident>,
    verify: Option<((u32,u32),f64,Instant)>,
}
#[derive(Default)]
pub(super) struct Watchdog {
    configs: HashMap<String, Config>,
    attempts: VecDeque<Instant>,
}
impl Watchdog {
    pub(super) fn observe(&mut self, key: &str, sample: Sample, now: Instant) -> Option<Observation> {
        let bucket = sample.bucket()?;
        if !sample.prefill.is_finite() || sample.prefill <= 0.0 { return None; }
        if !self.configs.contains_key(key) && self.configs.len() >= MAX_CONFIGS {
            // Bounded process-local history; do not retain stale configurations.
            self.configs.clear();
        }
        let config = self.configs.entry(key.to_owned()).or_default();
        let series = config.buckets.entry(bucket).or_default();
        let mut observation = None;
        if let Some((target, baseline, at)) = config.verify {
            if now.saturating_duration_since(at) > PENDING_LIFETIME {
                config.verify = None;
            } else if target == bucket {
                config.verify = None;
                let incident = Incident { observed: sample, baseline, at: now };
                observation = Some(if sample.prefill >= baseline * 0.7 {
                    Observation::Verified(incident)
                } else { Observation::StillSlow(incident) });
            }
        }
        if series.normal.len() >= MIN_SAMPLES {
            let mut sorted: Vec<_> = series.normal.iter().copied().collect();
            sorted.sort_by(f64::total_cmp);
            let baseline = sorted[sorted.len()/2];
            if sample.prefill < baseline * 0.65 {
                series.slow = series.slow.saturating_add(1);
                if (sample.prefill < baseline * 0.4 || series.slow >= 2)
                    && config.pending.is_none_or(|p| now.saturating_duration_since(p.at) > PENDING_LIFETIME)
                {
                    let incident = Incident { observed: sample, baseline, at: now };
                    config.pending = Some(incident);
                    return observation.or(Some(Observation::Degraded(incident)));
                }
                // Never teach the normal baseline a detected degradation.
                return observation;
            }
        }
        series.slow = 0;
        if series.normal.len() == HISTORY { series.normal.pop_front(); }
        series.normal.push_back(sample.prefill);
        // A transient slow round followed by normal work needs no reload.
        if config.pending.is_some_and(|p| p.observed.bucket() == Some(bucket)
            && sample.prefill >= p.baseline * 0.7) {
            config.pending = None;
        }
        observation
    }
    pub(super) fn take(&mut self, key: &str, reused: bool, pinned: bool, now: Instant) -> Option<Incident> {
        let config = self.configs.get_mut(key)?;
        if !reused {
            // Ordinary model loading already reset the runner.
            config.pending = None;
            return None;
        }
        let incident = config.pending?;
        if now.saturating_duration_since(incident.at) > PENDING_LIFETIME {
            config.pending = None;
            return None;
        }
        if pinned { return None; }
        self.attempts.retain(|at| now.saturating_duration_since(*at) < ATTEMPT_WINDOW);
        if self.attempts.len() >= MAX_ATTEMPTS ||
            self.attempts.back().is_some_and(|at| now.saturating_duration_since(*at) < COOLDOWN) {
            return None;
        }
        config.pending = None;
        self.attempts.push_back(now);
        Some(incident)
    }
    pub(super) fn reloaded(&mut self, key: &str, incident: Incident, now: Instant) {
        if let Some(config) = self.configs.get_mut(key) {
            if let Some(bucket) = incident.observed.bucket() {
                config.verify = Some((bucket, incident.baseline, now));
                if let Some(series) = config.buckets.get_mut(&bucket) { series.slow = 0; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const REQUEST: &str = "[21:08:31] request: POST /v1/chat/completions key=open model=Qwen4 prompt=13246 tok stream=true tools=0";
    const DONE: &str = "[21:09:24] done: key=open model=Qwen4 prompt=13246 tok (13 cached) -> 512 tok in 7.48 s, decode 68.5 tok/s, prefill 289.5 tok/s, expert hit rate 85.3%, MTP drafts accepted 226/303 (74.6%), finish=length";
    fn sample(prefill:f64)->Sample { Sample {prompt:13246,cached:13,prefill,decode:68.5} }
    #[test]
    fn failed_warmup_survives_false_success_and_is_model_scoped() {
        let load = "[21:24:22] loading D:/ai/Qwen4/Qwen4-00001-of-00002.gguf";
        let failure = "[21:24:27] warm-up: out of memory: 5 MiB requested with 238 MiB of VRAM free would cut into the 256 MiB --vram-margin";
        let done = "[21:24:27] warm-up: 512 tokens in 0.0 s\n[21:24:27] loaded Qwen4";
        let log = format!("{load}\n{failure}\n{done}");
        let got = parse_warmup_error(&log, "Qwen4").unwrap();
        assert!(got.contains("Ошибка прогрева"));
        assert!(got.contains("238 МиБ"));
        assert!(got.contains("256 МиБ"));
        assert!(parse_warmup_error(&log, "other").is_none());
        assert!(parse_warmup_error(&format!("{load}\n{done}"), "Qwen4").is_none());
        assert!(parse_warmup_error(&format!("{failure}\n{done}"), "Qwen4").is_none());
        assert!(parse_warmup_error(&format!("{log}\n{load}"), "Qwen4").is_none());
        assert!(parse_warmup_error(&format!("{log}\n{REQUEST}"), "Qwen4").is_none());
    }
    #[test]
    fn exact_failed_request_reports_vram_margin() {
        let done = DONE.replace("finish=length", "finish=error");
        let error = "[21:09:24] request 42: out of memory: 1 MiB requested with 164 MiB of VRAM free would cut into the 256 MiB --vram-margin";
        let log = format!("{REQUEST}\n{done}\n{error}");
        let got = parse_inference_error(&log, "Qwen4").unwrap();
        assert!(got.contains("164 МиБ"));
        assert!(got.contains("256 МиБ"));
        assert!(parse_inference_error(&log, "other").is_none());
        assert!(parse_inference_error(&format!("{REQUEST}\n{DONE}\n{error}"), "Qwen4").is_none());
        assert!(parse_inference_error(&format!("{log}\n{REQUEST}"), "Qwen4").is_none());
        assert!(parse_inference_error(&format!("{REQUEST}\n{error}"), "Qwen4").is_none());
        assert!(parse_inference_error(&format!("{REQUEST}\n{done}\n[21:09:24] request 42: private log text"), "Qwen4").is_none());
    }
    #[test]
    fn exact_completed_log_only() {
        let text = format!("{REQUEST}\n{DONE}");
        let got = parse(&text,"Qwen4").unwrap();
        assert_eq!(got.prefill,289.5);
        assert_eq!(got.cached,13);
        assert!(parse(&text,"other").is_none());
        assert!(parse(&format!("{REQUEST}\n{REQUEST}\n{DONE}"),"Qwen4").is_none());
        assert!(parse(&format!("{REQUEST}\n{DONE}\n{DONE}"),"Qwen4").is_none());
        assert!(parse(&text.replace("finish=length","finish=cancelled"),"Qwen4").is_none());
        assert!(parse(REQUEST,"Qwen4").is_none());
    }
    #[test]
    fn severe_drop_schedules_once_without_poisoning_baseline_and_verifies() {
        let mut w=Watchdog::default(); let now=Instant::now();
        for v in [1400.,1500.,1460.] { assert!(w.observe("a",sample(v),now).is_none()); }
        assert!(matches!(w.observe("a",sample(289.5),now),Some(Observation::Degraded(_))));
        assert!(w.take("b",true,false,now).is_none());
        assert!(w.take("a",true,true,now).is_none());
        let incident=w.take("a",true,false,now).unwrap();
        assert_eq!(incident.baseline,1460.);
        w.reloaded("a",incident,now);
        assert!(matches!(w.observe("a",sample(1450.),now),Some(Observation::Verified(_))));
        assert!(matches!(w.observe("a",sample(280.),now),Some(Observation::Degraded(_))));
        assert!(w.take("a",true,false,now).is_none());
        assert!(w.take("a",true,false,now+COOLDOWN).is_some());
        w.observe("a",sample(280.),now+COOLDOWN);
        assert!(w.take("a",true,false,now+COOLDOWN*2).is_none());
    }
    #[test]
    fn moderate_drops_need_two_comparable_samples_and_normal_load_clears_pending() {
        let mut w=Watchdog::default();let now=Instant::now();
        for _ in 0..3 { w.observe("a",sample(1500.),now); }
        assert!(w.observe("a",Sample{prompt:38,..sample(20.)},now).is_none());
        assert!(w.observe("a",Sample{cached:12000,..sample(20.)},now).is_none());
        assert!(w.observe("a",sample(800.),now).is_none());
        assert!(w.take("a",true,false,now).is_none());
        assert!(matches!(w.observe("a",sample(800.),now),Some(Observation::Degraded(_))));
        assert!(w.take("a",false,false,now).is_none());
        assert!(w.take("a",true,false,now).is_none());
    }
}
