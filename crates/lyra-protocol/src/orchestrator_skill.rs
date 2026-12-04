//! Read-only distribution of the version of the orchestrator guide shipped
//! with this server. Never read arbitrary paths or locally installed worker skills.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{hash::{DefaultHasher, Hash, Hasher}, sync::LazyLock};

pub const INSTRUCTIONS: &str = "When invoked, act as a delegation-only technical lead through Lyra Client project conversations. MCP only for Lyra: use exclusively the connected Lyra Client's advertised MCP tools and resources to control Lyra, inspect its state, delegate, wait and recover Lyra tasks. Never use the browser UI (including an open Lyra Client or Compute tab), computer-use, direct HTTP/REST/WebSocket or manual RPC requests, shell/CLI, host filesystem or other connectors to access Lyra, even read-only. Never ask another agent to bypass this restriction. If a Lyra operation is unavailable through MCP, report the blocker and ask the human owner; no alternative access to Lyra. Authorized terminal, project filesystem, HTTP/REST/WebSocket to non-Lyra services, browser and Computer Use for project verification (including testing the resulting website) remain allowed. Workers retain their authorized tools. Never implement or edit project source yourself; delegate implementation, routine discovery, builds, tests, review and fixes. Targeted project inspection and verification commands are allowed. Optimize verified delivery and orchestrator tokens using concise contracts, shared notes and worker evidence. Client injects standing worker rules automatically; never repeat guarded-tool ordering, conflict handling, generic verification, group-context or finish_task protocol in assignments. Send only task-specific objectives, scope, interfaces, constraints and acceptance criteria. For nontrivial requests compare a single-worker plan with coarse independent branches; respect the project's orchestration_strategy (balanced by default), critical path and parallel_allowed. Use suitable Compute alongside external nodes when useful, without splitting into microtasks or inventing work. Use Lyra MCP for Lyra state and targeted authorized project inspection for decisions and recovery. If no eligible worker is available, report the blocker instead of taking over. Read get_orchestrator_skill once per request (references on demand). Use list_projects and list_execution_nodes; node duties and orchestration_strategy are owner routing guidance, never permissions. Select exact eligible nodes and models, verify project grants and capacity, create or continue visible project groups and chats with real dependencies, and await their original group/chat/message IDs. Client owns Pi, skills, MCP and files; Compute provides inference. Use explicit review/fix messages, verify evidence, respect owner permissions and never replay uncertain work. Resolve unknown/attention messages with resolve_chat_message only after actual file and tool effects are established conclusively through authorized MCP evidence and/or targeted project inspection; leave unresolved and ask the owner when evidence is missing.";

const FILES: &[(&str, &str, &str)] = &[
    ("SKILL.md", "Lyra orchestrator guide", include_str!("../../../.agents/skills/lyra/SKILL.md")),
    ("references/project-pipelines.md", "Planning, groups, chats and messages", include_str!("../../../.agents/skills/lyra/references/project-pipelines.md")),
    ("references/models-and-context.md", "Model selection and context recovery", include_str!("../../../.agents/skills/lyra/references/models-and-context.md")),
];

static REVISION: LazyLock<String> = LazyLock::new(|| {
    let mut hasher = DefaultHasher::new();
    FILES.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
});

fn uri(path: &str) -> String { format!("lyra://orchestrator/{path}") }

pub fn list() -> Value {
    json!({"resources": FILES.iter().map(|(path, description, _)| json!({
        "uri": uri(path), "name": path, "description": description,
        "mimeType": "text/markdown"
    })).collect::<Vec<_>>()})
}

pub fn read(requested: &str) -> Option<Value> {
    let (_, _, text) = FILES.iter().find(|(path, _, _)| uri(path) == requested)?;
    Some(json!({"contents": [{"uri": requested, "mimeType": "text/markdown", "text": text}]}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    path: Option<String>,
}

pub fn get(request: Request) -> Result<String, String> {
    let path = request.path.as_deref().unwrap_or("SKILL.md");
    let (_, _, text) = FILES.iter().find(|(candidate, _, _)| *candidate == path)
        .ok_or_else(|| "Unknown guide path. Use SKILL.md, references/project-pipelines.md or references/models-and-context.md.".to_owned())?;
    Ok(format!("Lyra orchestrator guide · revision {} · {}\n\n{}", &*REVISION, path, text))
}

pub fn tool() -> Value {
    json!({
        "name": "get_orchestrator_skill",
        "description": "Read the current delegation-only Lyra orchestrator instructions before delegating a new request, unless already loaded for this request. Default returns SKILL.md; use path to read a linked reference on demand. No model inference, disk access, or project mutation.",
        "inputSchema": {"type": "object", "properties": {
            "path": {"type": "string", "enum": ["SKILL.md", "references/project-pipelines.md", "references/models-and-context.md"], "default": "SKILL.md"}
        }, "additionalProperties": false},
        "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_and_tool_use_the_same_embedded_guide() {
        let resources = list();
        assert_eq!(resources["resources"].as_array().unwrap().len(), FILES.len());
        for &(path, _, text) in FILES {
            let resource = read(&uri(path)).unwrap();
            assert_eq!(resource["contents"][0]["text"], text);
            let result = get(Request { path: Some(path.to_owned()) }).unwrap();
            assert!(result.ends_with(text));
            assert!(result.contains(REVISION.as_str()));
        }
        assert!(get(Request { path: None }).unwrap().ends_with(FILES[0].2));
    }

    #[test]
    fn embedded_instructions_require_mcp_only_access() {
        for text in [INSTRUCTIONS, FILES[0].2] {
            let lower = text.to_ascii_lowercase();
            for rule in ["mcp only for lyra", "browser ui", "computer-use", "http/rest/websocket", "shell/cli", "host filesystem", "blocker", "project verification", "website"] {
                assert!(lower.contains(rule), "missing access boundary: {rule}");
            }
        }
    }

    #[test]
    fn arbitrary_paths_are_not_resources() {
        assert!(get(Request { path: Some("../AGENTS.md".into()) }).is_err());
        assert!(read("file:///C:/Users/example/.codex/config.toml").is_none());
        assert!(read("lyra://orchestrator/../AGENTS.md").is_none());
    }
}
