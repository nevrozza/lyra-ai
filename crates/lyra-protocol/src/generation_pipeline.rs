//! Provider-neutral pipeline plans and in-memory state transitions.
//! No I/O, dispatch, authorization or process control occurs here. A trusted
//! Client runner must own the state, authenticate job results and persist it.
use std::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const VERSION: u32 = 1;
const MAX_PLAN: usize = 512 * 1024;
const MAX_STEPS: usize = 64;
const MAX_ARTIFACTS: usize = 64;

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !matches!(s, "." | "..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
fn bounded_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema_version: u32,
    pub id: String,
    pub revision: String,
    pub label: String,
    /// Topological order, not a requirement to execute independent jobs in order.
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub after: Vec<String>,
    pub action: Action,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Generate {
        /// Owner-configured source identity; never a URL or command.
        source: String,
        operation: String,
        revision: String,
        inputs: BTreeMap<String, Binding>,
    },
    Select {
        from: String,
        min: usize,
        max: usize,
    },
    Review {
        from: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Binding {
    Literal { value: Value },
    Artifacts { from: String },
}

impl Step {
    fn dependencies(&self) -> BTreeSet<&str> {
        let mut deps: BTreeSet<_> = self.after.iter().map(String::as_str).collect();
        match &self.action {
            Action::Generate { inputs, .. } => {
                for input in inputs.values() {
                    if let Binding::Artifacts { from } = input { deps.insert(from.as_str()); }
                }
            }
            Action::Select { from, .. } | Action::Review { from } => { deps.insert(from.as_str()); }
        }
        deps
    }
}

impl Plan {
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_PLAN { return Err("Pipeline plan too large".into()); }
        let plan: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != VERSION || !token(&self.id) || !token(&self.revision)
            || !bounded_text(&self.label, 256) || self.steps.is_empty() || self.steps.len() > MAX_STEPS
            || serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > MAX_PLAN {
            return Err("Invalid pipeline plan".into());
        }
        let mut seen = BTreeSet::new();
        for step in &self.steps {
            if !token(&step.id) || seen.contains(step.id.as_str()) || !bounded_text(&step.label, 256)
                || step.after.len() > MAX_STEPS
                || step.after.iter().collect::<BTreeSet<_>>().len() != step.after.len()
                || step.dependencies().iter().any(|dep| !seen.contains(dep)) {
                return Err(format!("Invalid or forward pipeline dependency: {}", step.id));
            }
            match &step.action {
                Action::Generate { source, operation, revision, inputs } => {
                    if !token(source) || !token(operation) || !token(revision) || inputs.len() > 64
                        || inputs.keys().any(|key| !token(key)) {
                        return Err("Invalid pipeline operation".into());
                    }
                }
                Action::Select { min, max, .. } if *min == 0 || min > max || *max > MAX_ARTIFACTS => {
                    return Err("Invalid pipeline selection bounds".into());
                }
                _ => {}
            }
            seen.insert(step.id.as_str());
        }
        Ok(())
    }
}

/// A Client-owned staged artifact identity. Origin, MIME, permissions, bytes and
/// cross-source upload are checked by the future runner's artifact store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Running { attempt: u32 },
    Succeeded(Vec<Artifact>),
    Failed(String),
    ChangesRequested(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ready {
    Generate(String),
    Select(String),
    Review(String),
}

#[derive(Clone, Debug)]
pub struct Dispatch {
    pub source: String,
    pub operation: String,
    pub revision: String,
    pub inputs: Map<String, Value>,
    pub attempt: u32,
}

pub struct Run {
    plan: Plan,
    states: BTreeMap<String, State>,
    next_attempt: u32,
}

fn valid_artifacts(artifacts: &[Artifact]) -> bool {
    !artifacts.is_empty() && artifacts.len() <= MAX_ARTIFACTS
        && artifacts.iter().all(|a| token(&a.0))
        && artifacts.iter().map(|a| &a.0).collect::<BTreeSet<_>>().len() == artifacts.len()
}

impl Run {
    pub fn new(plan: Plan) -> Result<Self, String> {
        plan.validate()?;
        let states = plan.steps.iter().map(|s| (s.id.clone(), State::Pending)).collect();
        Ok(Self { plan, states, next_attempt: 1 })
    }

    pub fn state(&self, id: &str) -> Option<&State> { self.states.get(id) }

    fn step(&self, id: &str) -> Result<&Step, String> {
        self.plan.steps.iter().find(|step| step.id == id).ok_or_else(|| "Unknown pipeline step".into())
    }

    fn is_ready(&self, step: &Step) -> bool {
        matches!(self.state(&step.id), Some(State::Pending))
            && step.dependencies().iter().all(|dep| matches!(self.state(dep), Some(State::Succeeded(_))))
    }

    pub fn ready(&self) -> Vec<Ready> {
        self.plan.steps.iter().filter(|step| self.is_ready(step)).map(|step| match &step.action {
            Action::Generate { .. } => Ready::Generate(step.id.clone()),
            Action::Select { .. } => Ready::Select(step.id.clone()),
            Action::Review { .. } => Ready::Review(step.id.clone()),
        }).collect()
    }

    fn artifacts(&self, id: &str) -> Result<&[Artifact], String> {
        match self.state(id) {
            Some(State::Succeeded(items)) => Ok(items),
            _ => Err("Pipeline dependency is not complete".into()),
        }
    }

    /// The caller resolves the exact source's catalog and verifies all artifact
    /// ownership before dispatch. No fallback to a different source/revision.
    pub fn begin(&mut self, id: &str, source: &str, catalog: &crate::generation::Catalog) -> Result<Dispatch, String> {
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline step is not ready".into()); }
        let Action::Generate { source: expected, operation, revision, inputs } = &step.action else {
            return Err("Pipeline step requires human input".into());
        };
        if source != expected { return Err("Wrong pipeline source".into()); }
        catalog.validate()?;
        let op = catalog.operation(operation, revision).ok_or("Pipeline operation revision unavailable")?;
        let mut values = Map::new();
        for (key, binding) in inputs {
            let value = match binding {
                Binding::Literal { value } => {
                    // Asset values must come from trusted staged outputs, not
                    // arbitrary strings invented inside the plan.
                    if op.fields.iter().any(|f| f.id == *key && matches!(&f.control, crate::generation::Control::Assets { .. })) {
                        return Err("Use artifact bindings for pipeline asset inputs".into());
                    }
                    value.clone()
                }
                Binding::Artifacts { from } => {
                    if !op.fields.iter().any(|f| f.id == *key && matches!(&f.control, crate::generation::Control::Assets { .. })) {
                        return Err("Artifact binding requires an asset field".into());
                    }
                    Value::Array(self.artifacts(from)?.iter().map(|a| Value::String(a.0.clone())).collect())
                }
            };
            values.insert(key.clone(), value);
        }
        let attempt = self.next_attempt;
        let dispatch = Dispatch { source: expected.clone(), operation: operation.clone(), revision: revision.clone(),
            inputs: op.normalize_inputs(&values)?, attempt };
        self.next_attempt = attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        self.states.insert(id.into(), State::Running { attempt });
        Ok(dispatch)
    }

    pub fn complete(&mut self, id: &str, attempt: u32, artifacts: Vec<Artifact>) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if !valid_artifacts(&artifacts) { return Err("Invalid pipeline artifacts".into()); }
        self.states.insert(id.into(), State::Succeeded(artifacts));
        Ok(())
    }

    pub fn fail(&mut self, id: &str, attempt: u32, error: String) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if !bounded_text(&error, 4096) { return Err("Invalid pipeline error".into()); }
        self.states.insert(id.into(), State::Failed(error));
        Ok(())
    }

    fn check_attempt(&self, id: &str, attempt: u32) -> Result<(), String> {
        if self.state(id) != Some(&State::Running { attempt }) { return Err("Stale pipeline attempt".into()); }
        Ok(())
    }

    /// The future runner must verify an explicit user action before invoking
    /// any human gate transition; model output alone is not consent.
    pub fn select(&mut self, id: &str, chosen: Vec<Artifact>) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline selection is not ready".into()); }
        let Action::Select { from, min, max } = &step.action else { return Err("Not a selection step".into()); };
        if !valid_artifacts(&chosen) || !(*min..=*max).contains(&chosen.len())
            || chosen.iter().any(|a| !self.artifacts(from).is_ok_and(|items| items.contains(a))) {
            return Err("Invalid pipeline selection".into());
        }
        self.states.insert(id.into(), State::Succeeded(chosen));
        Ok(())
    }

    pub fn approve(&mut self, id: &str) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline review is not ready".into()); }
        let Action::Review { from } = &step.action else { return Err("Not a review step".into()); };
        let approved = self.artifacts(from)?.to_vec();
        self.states.insert(id.into(), State::Succeeded(approved));
        Ok(())
    }

    pub fn request_changes(&mut self, id: &str, feedback: String) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) || !matches!(&step.action, Action::Review { .. }) || !bounded_text(&feedback, 8192) {
            return Err("Invalid pipeline review feedback".into());
        }
        self.states.insert(id.into(), State::ChangesRequested(feedback));
        Ok(())
    }

    /// An explicit retry invalidates only this step and transitive dependents.
    /// No in-flight attempt can be discarded. The runner must record old
    /// states/artifacts before calling this method; it must never delete files.
    /// Changed prompts/parameters require a separately validated plan revision.
    pub fn retry(&mut self, id: &str) -> Result<(), String> {
        self.step(id)?;
        if !matches!(self.state(id), Some(State::Succeeded(_) | State::Failed(_) | State::ChangesRequested(_))) {
            return Err("Pipeline step cannot be retried".into());
        }
        let mut affected = BTreeSet::from([id.to_owned()]);
        for step in &self.plan.steps {
            if step.dependencies().iter().any(|dep| affected.contains(*dep)) {
                affected.insert(step.id.clone());
            }
        }
        if affected.iter().any(|step| matches!(self.state(step), Some(State::Running { .. }))) {
            return Err("Wait for affected pipeline jobs before retrying".into());
        }
        for step in affected { self.states.insert(step, State::Pending); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan() -> Plan {
        Plan::from_json(include_bytes!("../fixtures/generation-pipeline.json")).unwrap()
    }
    fn catalog() -> crate::generation::Catalog {
        crate::generation::Catalog::from_json(include_bytes!("../fixtures/generation-catalog.json")).unwrap()
    }
    fn items(ids: &[&str]) -> Vec<Artifact> { ids.iter().map(|id| Artifact((*id).into())).collect() }

    #[test]
    fn generation_waits_for_selection_and_review_then_switches_source() {
        let mut run = Run::new(plan()).unwrap();
        let catalog = catalog();
        assert_eq!(run.ready(), vec![Ready::Generate("concepts".into())]);
        assert!(run.begin("concepts", "other", &catalog).is_err());
        let job = run.begin("concepts", "images", &catalog).unwrap();
        assert!(run.ready().is_empty());
        run.complete("concepts", job.attempt, items(&["a","b","c","d","e"])).unwrap();
        assert_eq!(run.ready(), vec![Ready::Select("choose".into())]);
        assert!(run.select("choose", items(&["outside"])).is_err());
        run.select("choose", items(&["b"])).unwrap();
        let views = run.begin("views", "images", &catalog).unwrap();
        assert_eq!(views.inputs["references"], json!(["b"]));
        run.complete("views", views.attempt, items(&["front","side","back"])).unwrap();
        assert_eq!(run.ready(), vec![Ready::Review("review".into())]);
        assert!(run.begin("mesh", "geometry", &catalog).is_err());
        run.approve("review").unwrap();
        let mesh = run.begin("mesh", "geometry", &catalog);
        // Fixture mesh accepts one reference, not three. Never silently drop
        // views or coerce a provider's inputs to make a plan executable.
        assert!(mesh.is_err());
    }

    #[test]
    fn feedback_blocks_downstream_and_retry_invalidates_only_dependents() {
        let mut run = Run::new(plan()).unwrap();
        let catalog = catalog();
        let first = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", first.attempt, items(&["a"])).unwrap();
        run.select("choose", items(&["a"])).unwrap();
        let views = run.begin("views", "images", &catalog).unwrap();
        run.complete("views", views.attempt, items(&["front"])).unwrap();
        run.request_changes("review", "Fix the side view".into()).unwrap();
        assert!(run.ready().is_empty());
        run.retry("views").unwrap();
        assert!(matches!(run.state("choose"), Some(State::Succeeded(_))));
        let next = run.begin("views", "images", &catalog).unwrap();
        assert_ne!(views.attempt, next.attempt);
        assert!(run.complete("views", views.attempt, items(&["stale"])).is_err());
        assert!(run.retry("choose").is_err());
        run.complete("views", next.attempt, items(&["new"])).unwrap();
        run.approve("review").unwrap();
        let mesh = run.begin("mesh", "geometry", &catalog).unwrap();
        assert_eq!(mesh.source, "geometry");
        assert_eq!(mesh.inputs["reference"], json!(["new"]));
    }

    #[test]
    fn rejects_forward_dependencies_duplicate_steps_and_unsupported_version() {
        let mut p = plan();
        p.steps[0].after.push("mesh".into());
        assert!(p.validate().is_err());
        let mut p = plan();
        p.steps[1].id = p.steps[0].id.clone();
        assert!(p.validate().is_err());
        let mut p = plan();
        p.schema_version += 1;
        assert!(p.validate().is_err());
    }
}
