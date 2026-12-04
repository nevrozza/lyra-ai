//! Bounded GGUF metadata inspection. Never reads tensor data or runs Jinja.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Read, Seek},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::ollama::Think;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::server) enum ThinkingCapability {
    Toggle,
    // Explicit Qwen-style four-level effort contract in the GGUF template.
    Effort,
    // Inkling's effort map controls intensity, not the presence of reasoning.
    ResidualEffort,
    // Recognizable plain generation template without a reasoning protocol.
    NonThinking,
    // Reasoning markers exist, but switchability is not established.
    Reasoning,
    #[default]
    Unknown,
}

impl ThinkingCapability {
    pub(in crate::server) fn effective(self, saved: Option<Think>) -> Option<Think> {
        match (self, saved) {
            (Self::NonThinking, _) => Some(Think::Enabled(false)),
            // Existing binary On preferences mean normal thinking, not xhigh.
            (Self::Effort, Some(Think::Enabled(true))) => Some(Think::Level("high".into())),
            (_, saved) => saved,
        }
    }

    pub(in crate::server) fn options(self) -> Vec<Think> {
        match self {
            Self::Toggle => vec![Think::Enabled(false), Think::Enabled(true)],
            Self::Effort => vec![Think::Enabled(false), Think::Level("low".into()),
                Think::Level("high".into()), Think::Level("xhigh".into())],
            Self::ResidualEffort => ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
                .into_iter().map(|level| Think::Level(level.into())).collect(),
            _ => Vec::new(),
        }
    }

    pub(in crate::server) fn default_value(self) -> Option<Think> {
        match self {
            Self::Toggle => Some(Think::Enabled(true)),
            Self::Effort | Self::ResidualEffort => Some(Think::Level("high".into())),
            Self::NonThinking => Some(Think::Enabled(false)),
            _ => None,
        }
    }

    pub(in crate::server) fn residual_reasoning(self) -> bool {
        self == Self::ResidualEffort
    }

    pub(in crate::server) fn accepts_saved(self, saved: &Think) -> bool {
        if self == Self::NonThinking && *saved == Think::Enabled(false) {
            return true;
        }
        self.effective(Some(saved.clone())).is_some_and(|value| self.options().contains(&value))
    }
}

fn classify(template: &str) -> ThinkingCapability {
    use ThinkingCapability::*;
    // Do not infer effort levels from a model name or an isolated variable.
    // The Qwen-style template explicitly validates the supported values.
    let normalized = template.replace('"', "'");
    // Match the explicit numeric effort contract and its use in the
    // rendered prompt. An arbitrary mention of effort_map is not evidence.
    let compact: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("seteffort_map=")
        && compact.contains("seteff=reasoning_effortifreasoning_effortisdefinedandreasoning_effortisnotnoneelse0.9")
        && compact.contains("effort_map[key]")
        && template.contains("Thinking effort level:")
        && compact.split("seteffort_map=").skip(1).any(|rest| {
            let Some(rest) = rest.strip_prefix('{') else { return false; };
            let Some((map, _)) = rest.split_once('}') else { return false; };
            let mut entries: Vec<_> = map.split(',').filter(|v| !v.is_empty()).collect();
            entries.sort_unstable();
            entries == ["'high':0.9", "'low':0.2", "'max':0.99", "'medium':0.7",
                "'minimal':0.1", "'none':0.0", "'xhigh':0.99"]
        })
    {
        return ResidualEffort;
    }
    if normalized.contains("reasoning_effort not in") &&
        normalized.split("reasoning_effort not in").skip(1).any(|rest| {
            let Some(rest) = rest.trim_start().strip_prefix('(') else { return false; };
            let Some((values, _)) = rest.split_once(')') else { return false; };
            let mut values: Vec<_> = values.split(',').map(str::trim).collect();
            values.sort_unstable();
            values == ["'high'", "'low'", "'off'", "'xhigh'"]
        })
    {
        return Effort;
    }
    if template.contains("enable_thinking") {
        return Toggle;
    }
    // Natural-language instructions about reasoning are not protocol markers.
    // In particular, ordinary tool templates may mention optional reasoning.
    if ["<think>", "</think>", "reasoning_content", "thinking_budget",
        "reasoning_effort", "<|channel|>", "<|analysis|>", "<|thinking|>",
        "<|think|>", "<|start_of_thinking|>", "<start_of_thought>",
        "preserve_thinking", "thinking_mode"]
        .iter().any(|marker| template.contains(*marker)) {
        return Reasoning;
    }
    // Only classify a recognizable plain ChatML generation header. Arbitrary
    // templates (including unknown architectures) stay unknown. This is
    // evidence about the template, not proof about the model's training.
    if template.contains("add_generation_prompt")
        && template.contains("<|im_start|>assistant")
        && template.contains("<|im_end|>") {
        NonThinking
    } else {
        Unknown
    }
}

const HEADER_LIMIT: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: u64 = 65_536;
const MAX_ARRAY_ITEMS: u64 = 4_194_304;
const MAX_KEY: u64 = 16_384;
const MAX_TEMPLATE: u64 = 2 * 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Unsupported or invalid GGUF metadata")
}

struct Header<R> {
    reader: BufReader<R>,
    remaining: u64,
}

impl<R: Read + Seek> Header<R> {
    fn new(reader: R, length: u64) -> Self {
        Self { reader: BufReader::new(reader), remaining: length.min(HEADER_LIMIT) }
    }
    fn reserve(&mut self, n: u64) -> io::Result<()> {
        self.remaining = self.remaining.checked_sub(n).ok_or_else(invalid)?;
        Ok(())
    }
    fn fixed<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.reserve(N as u64)?;
        let mut bytes = [0; N];
        self.reader.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    fn u32(&mut self) -> io::Result<u32> { Ok(u32::from_le_bytes(self.fixed()?)) }
    fn u64(&mut self) -> io::Result<u64> { Ok(u64::from_le_bytes(self.fixed()?)) }
    fn string(&mut self, max: u64) -> io::Result<String> {
        let n = self.u64()?;
        if n > max { return Err(invalid()); }
        self.reserve(n)?;
        let mut bytes = vec![0; n as usize];
        self.reader.read_exact(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| invalid())
    }
    fn skip(&mut self, n: u64) -> io::Result<()> {
        self.reserve(n)?;
        self.reader.seek_relative(n as i64)
    }
    fn skip_string(&mut self) -> io::Result<()> {
        let n = self.u64()?;
        self.skip(n)
    }
    fn skip_value(&mut self, kind: u32) -> io::Result<()> {
        match kind {
            8 => self.skip_string(),
            9 => {
                let element = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY_ITEMS { return Err(invalid()); }
                if element == 8 {
                    for _ in 0..count { self.skip_string()?; }
                    Ok(())
                } else {
                    self.skip(count.checked_mul(scalar_width(element)?).ok_or_else(invalid)?)
                }
            }
            _ => self.skip(scalar_width(kind)?),
        }
    }
    fn chat_template(mut self) -> io::Result<Option<String>> {
        if self.fixed::<4>()? != *b"GGUF" || !matches!(self.u32()?, 2 | 3) {
            return Err(invalid());
        }
        let _tensor_count = self.u64()?;
        let count = self.u64()?;
        if count > MAX_ENTRIES { return Err(invalid()); }
        let mut template = None;
        for _ in 0..count {
            let key = self.string(MAX_KEY)?;
            let kind = self.u32()?;
            if key == "tokenizer.chat_template" {
                if kind != 8 || template.is_some() { return Err(invalid()); }
                template = Some(self.string(MAX_TEMPLATE)?);
            } else {
                self.skip_value(kind)?;
            }
        }
        Ok(template)
    }
}

fn scalar_width(kind: u32) -> io::Result<u64> {
    match kind {
        0 | 1 | 7 => Ok(1), // u8, i8, bool
        2 | 3 => Ok(2), // u16, i16
        4 | 5 | 6 => Ok(4), // u32, i32, f32
        10 | 11 | 12 => Ok(8), // u64, i64, f64
        _ => Err(invalid()), // unsupported types, including nested arrays
    }
}

#[derive(Default)]
pub(super) struct CapabilityCache {
    entries: BTreeMap<PathBuf, (u64, SystemTime, ThinkingCapability)>,
}

impl CapabilityCache {
    pub(super) fn thinking(&mut self, path: &Path) -> ThinkingCapability {
        let Ok(file) = File::open(path) else { return ThinkingCapability::Unknown; };
        let Ok(meta) = file.metadata() else { return ThinkingCapability::Unknown; };
        if !meta.is_file() { return ThinkingCapability::Unknown; }
        let len = meta.len();
        let modified = meta.modified().ok();
        if let Some((size, stamp, capability)) = self.entries.get(path)
            && *size == len && Some(*stamp) == modified {
            return *capability;
        }
        let Ok(template) = Header::new(file, len).chat_template() else { return ThinkingCapability::Unknown; };
        let capability = template.as_deref().map(classify).unwrap_or_default();
        if let Some(stamp) = modified {
            if self.entries.len() >= 256 { self.entries.clear(); }
            self.entries.insert(path.to_owned(), (len, stamp, capability));
        }
        capability
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    const PLAIN: &str = r#"{% for message in messages %}{{ message.content }}<|im_end|>{% endfor %}{% if add_generation_prompt %}{{ '<|im_start|>assistant\n' }}{% endif %}"#;

    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    fn fixture(template: &str) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&3u64.to_le_bytes());
        string(&mut out, "tokenizer.ggml.tokens");
        out.extend_from_slice(&9u32.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&2u64.to_le_bytes());
        string(&mut out, "foo");
        string(&mut out, "<think>"); // vocabulary alone is not capability evidence
        string(&mut out, "tokenizer.ggml.scores");
        out.extend_from_slice(&9u32.to_le_bytes());
        out.extend_from_slice(&6u32.to_le_bytes());
        out.extend_from_slice(&2u64.to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        string(&mut out, "tokenizer.chat_template");
        out.extend_from_slice(&8u32.to_le_bytes());
        string(&mut out, template);
        out
    }

    #[test]
    fn reads_template_after_tokenizer_arrays_without_reading_weights() {
        let mut bytes = fixture(PLAIN);
        bytes.extend_from_slice(b"tensor bytes are not metadata");
        let length = bytes.len() as u64;
        let found = Header::new(Cursor::new(bytes), length).chat_template().unwrap().unwrap();
        assert_eq!(found, PLAIN);
        assert_eq!(classify(&found), ThinkingCapability::NonThinking);
    }

    #[test]
    fn distinguishes_switchable_reasoning_plain_and_unknown_templates() {
        use ThinkingCapability::*;
        assert_eq!(classify(&format!("{PLAIN} optional reasoning for your function call")), NonThinking);
        assert_eq!(classify(&format!("{PLAIN} {{% if enable_thinking %}}<think>{{% endif %}}")), Toggle);
        assert_eq!(classify(&format!("{PLAIN}<think>")), Reasoning);
        assert_eq!(classify("<|channel|>analysis"), Reasoning);
        assert_eq!(classify("unrecognized template"), Unknown);
        assert!(matches!(NonThinking.effective(Some(Think::Enabled(true))), Some(Think::Enabled(false))));
        assert!(matches!(Unknown.effective(Some(Think::Enabled(true))), Some(Think::Enabled(true))));
    }

    #[test]
    fn effort_requires_explicit_supported_levels_and_keeps_legacy_on() {
        use ThinkingCapability::*;
        let template = "{% if reasoning_effort not in ('xhigh', 'high', 'low', 'off') %}{% endif %}{% if enable_thinking %}<think>{% endif %}";
        assert_eq!(classify(template), Effort);
        assert_eq!(Effort.options(), vec![Think::Enabled(false), Think::Level("low".into()),
            Think::Level("high".into()), Think::Level("xhigh".into())]);
        assert_eq!(Effort.effective(Some(Think::Enabled(true))), Effort.default_value());
        assert!(!Effort.accepts_saved(&Think::Level("medium".into())));
        assert_eq!(classify("reasoning_effort"), Reasoning);
        assert!(Reasoning.options().is_empty());
        assert!(Unknown.options().is_empty());
        assert!(NonThinking.options().is_empty());
    }

    #[test]
    fn numeric_effort_contract_is_not_an_off_switch() {
        use ThinkingCapability::*;
        let template = r#"{% set effort_map = {"none": 0.0, "minimal": 0.1, "low": 0.2, "medium": 0.7, "high": 0.9, "xhigh": 0.99, "max": 0.99} %}
        {% set eff = reasoning_effort if reasoning_effort is defined and reasoning_effort is not none else 0.9 %}
        {% set num = effort_map[key] %}Thinking effort level: {{ num }}"#;
        let bytes = fixture(template);
        let len = bytes.len() as u64;
        let found = Header::new(Cursor::new(bytes), len).chat_template().unwrap().unwrap();
        assert_eq!(classify(&found), ResidualEffort);
        assert!(ResidualEffort.residual_reasoning());
        assert_eq!(ResidualEffort.default_value(), Some(Think::Level("high".into())));
        assert_eq!(ResidualEffort.options().len(), 7);
        assert!(ResidualEffort.options().contains(&Think::Level("none".into())));
        assert!(!ResidualEffort.options().contains(&Think::Enabled(false)));
        assert!(!ResidualEffort.options().contains(&Think::Level("off".into())));
        assert_eq!(classify(&template.replace("0.7", "0.5")), Reasoning);
        assert_eq!(classify(&template.replace("Thinking effort level:", "unused")), Reasoning);
        assert!(!Effort.residual_reasoning());
    }

    #[test]
    fn rejects_truncated_and_oversized_metadata() {
        let mut bytes = fixture(PLAIN);
        bytes.pop();
        let length = bytes.len() as u64;
        assert!(Header::new(Cursor::new(bytes), length).chat_template().is_err());
        let mut bytes = fixture(PLAIN);
        bytes[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        let length = bytes.len() as u64;
        assert!(Header::new(Cursor::new(bytes), length).chat_template().is_err());
    }
}
