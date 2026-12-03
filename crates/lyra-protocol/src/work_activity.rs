//! Bounded, display-only Work tool metadata shared by execution adapters.
use serde::{Deserialize, Serialize};
pub const MAX_TOOL_ACTIVITY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPhase { Generating, Queued, Executing, Returned }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolActivity {
    name: String,
    phase: ToolPhase,
}
impl ToolActivity {
    pub fn new(name: &str, phase: ToolPhase) -> Option<Self> {
        if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return None;
        }
        Some(Self { name: name.into(), phase })
    }
    pub fn phase(&self) -> ToolPhase { self.phase }
    pub fn mark_returned(&mut self) { self.phase = ToolPhase::Returned; }
    pub fn validated(self) -> Option<Self> { Self::new(&self.name, self.phase) }
}
/// Append chronological metadata, keeping only the latest bounded window.
pub fn push_recent(items: &mut Vec<ToolActivity>, item: ToolActivity) {
    if items.len() >= MAX_TOOL_ACTIVITY {
        let remove = items.len() - MAX_TOOL_ACTIVITY + 1;
        items.drain(..remove);
    }
    items.push(item);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_is_bounded_and_contains_no_arguments() {
        assert!(ToolActivity::new("secret/path", ToolPhase::Executing).is_none());
        assert!(ToolActivity::new(&"a".repeat(65), ToolPhase::Executing).is_none());
        let mut items = Vec::new();
        for i in 0..10 {
            push_recent(&mut items, ToolActivity::new(&format!("tool_{i}"), ToolPhase::Executing).unwrap());
        }
        assert_eq!(items.len(), MAX_TOOL_ACTIVITY);
        assert_eq!(items[0].name, "tool_2");
        items.last_mut().unwrap().mark_returned();
        assert_eq!(serde_json::to_value(items.last().unwrap()).unwrap(), serde_json::json!({"name":"tool_9","phase":"returned"}));
    }
}
