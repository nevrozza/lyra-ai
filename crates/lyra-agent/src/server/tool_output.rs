//! Shared compatibility response envelope used by MCP and the dashboard chat API.
use serde_json::{Value, json};
use super::execution::{GenerationInfo, Outcome};

pub(super) struct ToolOutput {
    pub(super) text: String,
    pub(super) is_error: bool,
    pub(super) generation: Option<GenerationInfo>,
}

impl ToolOutput {
    pub(super) fn into_result(self) -> Value {
        let mut result = json!({"content": [{"type": "text", "text": self.text}]});
        if self.is_error {
            result["isError"] = json!(true);
        }
        if let Some(generation) = self.generation {
            result["structuredContent"] = json!(generation);
        }
        result
    }
}

impl From<Outcome> for ToolOutput {
    fn from(outcome: Outcome) -> Self {
        Self { text: outcome.text, is_error: outcome.is_error, generation: Some(outcome.generation) }
    }
}
