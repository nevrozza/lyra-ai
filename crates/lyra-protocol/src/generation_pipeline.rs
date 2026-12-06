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
const MAX_RESULT_VERSIONS: usize = 1024;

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
    /// Explicit checkpoint for a user or an authorized agent to edit a result.
    Edit {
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
            Action::Select { from, .. } | Action::Review { from } | Action::Edit { from } => { deps.insert(from.as_str()); }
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
    Edit(String),
}

/// Provenance is assigned by the trusted Client, not by an editor or model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Editor {
    User,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultOrigin {
    Generated,
    Selected,
    Approved,
    Edited(Editor),
    PassedThrough,
    Restored { version: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultVersion {
    pub artifacts: Vec<Artifact>,
    pub origin: ResultOrigin,
}

/// A lease on one result and its dependent branch. The runner must stage
/// immutable originals and use a separate writable copy for external editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intervention {
    pub step: String,
    pub attempt: u32,
    pub editor: Editor,
    pub original: Vec<Artifact>,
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
    versions: BTreeMap<String, Vec<ResultVersion>>,
    intervention: Option<Intervention>,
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
        Ok(Self { plan, states, next_attempt: 1, versions: BTreeMap::new(), intervention: None })
    }

    pub fn state(&self, id: &str) -> Option<&State> { self.states.get(id) }

    fn step(&self, id: &str) -> Result<&Step, String> {
        self.plan.steps.iter().find(|step| step.id == id).ok_or_else(|| "Unknown pipeline step".into())
    }

    pub fn versions(&self, id: &str) -> &[ResultVersion] {
        self.versions.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn intervention(&self) -> Option<&Intervention> {
        self.intervention.as_ref()
    }

    fn affected(&self, id: &str) -> BTreeSet<String> {
        let mut affected = BTreeSet::from([id.to_owned()]);
        for step in &self.plan.steps {
            if step.dependencies().iter().any(|dep| affected.contains(*dep)) {
                affected.insert(step.id.clone());
            }
        }
        affected
    }

    fn edit_blocks(&self, id: &str) -> bool {
        self.intervention.as_ref().is_some_and(|edit| self.affected(&edit.step).contains(id))
    }

    fn is_ready(&self, step: &Step) -> bool {
        !self.edit_blocks(&step.id) && matches!(self.state(&step.id), Some(State::Pending))
            && step.dependencies().iter().all(|dep| matches!(self.state(dep), Some(State::Succeeded(_))))
    }

    pub fn ready(&self) -> Vec<Ready> {
        self.plan.steps.iter().filter(|step| self.is_ready(step)).map(|step| match &step.action {
            Action::Generate { .. } => Ready::Generate(step.id.clone()),
            Action::Select { .. } => Ready::Select(step.id.clone()),
            Action::Review { .. } => Ready::Review(step.id.clone()),
            Action::Edit { .. } => Ready::Edit(step.id.clone()),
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
        self.publish(id, artifacts, ResultOrigin::Generated)
    }

    fn publish(&mut self, id: &str, artifacts: Vec<Artifact>, origin: ResultOrigin) -> Result<(), String> {
        if self.versions.values().map(Vec::len).sum::<usize>() >= MAX_RESULT_VERSIONS {
            return Err("Pipeline result history limit reached".into());
        }
        self.versions.entry(id.into()).or_default().push(ResultVersion { artifacts: artifacts.clone(), origin });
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
        self.publish(id, chosen, ResultOrigin::Selected)
    }

    pub fn approve(&mut self, id: &str) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline review is not ready".into()); }
        let Action::Review { from } = &step.action else { return Err("Not a review step".into()); };
        let approved = self.artifacts(from)?.to_vec();
        self.publish(id, approved, ResultOrigin::Approved)
    }

    pub fn request_changes(&mut self, id: &str, feedback: String) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) || !matches!(&step.action, Action::Review { .. }) || !bounded_text(&feedback, 8192) {
            return Err("Invalid pipeline review feedback".into());
        }
        self.states.insert(id.into(), State::ChangesRequested(feedback));
        Ok(())
    }

    /// Begin a planned edit checkpoint or intervene at a completed generation/edit
    /// step. Human selection and approval gates cannot be bypassed by replacing
    /// their results. No affected job may be in flight; unrelated branches can run.
    pub fn begin_intervention(&mut self, id: &str, editor: Editor) -> Result<Intervention, String> {
        if self.intervention.is_some() { return Err("Finish the current intervention first".into()); }
        let step = self.step(id)?;
        let original = match (&step.action, self.state(id)) {
            (Action::Generate { .. } | Action::Edit { .. }, Some(State::Succeeded(items))) => items.clone(),
            (Action::Edit { from }, Some(State::Pending)) if self.is_ready(step) => self.artifacts(from)?.to_vec(),
            _ => return Err("Pipeline step cannot be edited".into()),
        };
        if self.affected(id).iter().any(|step| matches!(self.state(step), Some(State::Running { .. }))) {
            return Err("Wait for affected pipeline jobs before editing".into());
        }
        let attempt = self.next_attempt;
        self.next_attempt = attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        let edit = Intervention { step: id.into(), attempt, editor, original };
        self.intervention = Some(edit.clone());
        Ok(edit)
    }

    fn check_intervention(&self, attempt: u32) -> Result<&Intervention, String> {
        self.intervention.as_ref().filter(|edit| edit.attempt == attempt)
            .ok_or_else(|| "Stale pipeline intervention".into())
    }

    /// Cancel only the edit lease; original and downstream results are untouched.
    pub fn cancel_intervention(&mut self, attempt: u32) -> Result<(), String> {
        self.check_intervention(attempt)?;
        self.intervention = None;
        Ok(())
    }

    /// The caller verifies ownership, actual bytes/media types, permissions
    /// and explicit acceptance of the staged output before committing.
    /// Changed files must have new immutable IDs. Unchanged files may be reused.
    /// A planned checkpoint may explicitly pass through the original result.
    pub fn finish_intervention(&mut self, attempt: u32, artifacts: Vec<Artifact>) -> Result<(), String> {
        let edit = self.check_intervention(attempt)?;
        if !valid_artifacts(&artifacts) { return Err("Invalid edited artifacts".into()); }
        if artifacts == edit.original {
            if !matches!(self.state(&edit.step), Some(State::Pending)) {
                return Err("No changed result; cancel the intervention instead".into());
            }
            return self.commit_intervention(attempt, artifacts, ResultOrigin::PassedThrough);
        }
        // Every newly selected output must be staged by the caller. Historical
        // versions are restored through the explicit restore operation.
        if self.versions(&edit.step).iter().any(|v| v.artifacts == artifacts) {
            return Err("Use explicit version restore".into());
        }
        let origin = ResultOrigin::Edited(edit.editor);
        self.commit_intervention(attempt, artifacts, origin)
    }

    /// Restore a prior successful version of the same step. Version indices
    /// are zero-based and stable; restoring creates another history entry.
    pub fn restore_intervention(&mut self, attempt: u32, version: usize) -> Result<(), String> {
        let edit = self.check_intervention(attempt)?;
        let artifacts = self.versions(&edit.step).get(version)
            .ok_or("Unknown pipeline result version")?.artifacts.clone();
        if artifacts == edit.original { return Err("Version is already active".into()); }
        self.commit_intervention(attempt, artifacts, ResultOrigin::Restored { version })
    }

    fn commit_intervention(&mut self, attempt: u32, artifacts: Vec<Artifact>, origin: ResultOrigin) -> Result<(), String> {
        let id = self.check_intervention(attempt)?.step.clone();
        let affected = self.affected(&id);
        if affected.iter().any(|step| matches!(self.state(step), Some(State::Running { .. }))) {
            return Err("Affected pipeline job is running".into());
        }
        // Publish first: a history limit error leaves the lease and all states
        // unchanged. Old versions remain addressable even after invalidation.
        self.publish(&id, artifacts, origin)?;
        for step in affected {
            if step != id { self.states.insert(step, State::Pending); }
        }
        self.intervention = None;
        Ok(())
    }

    /// An explicit retry invalidates only this step and transitive dependents.
    /// No in-flight attempt or active edit may be discarded. Successful result
    /// versions remain in history; the runner persists them and never deletes files.
    /// Changed prompts/parameters require a separately validated plan revision.
    pub fn retry(&mut self, id: &str) -> Result<(), String> {
        self.step(id)?;
        if !matches!(self.state(id), Some(State::Succeeded(_) | State::Failed(_) | State::ChangesRequested(_))) {
            return Err("Pipeline step cannot be retried".into());
        }
        let affected = self.affected(id);
        if self.intervention.as_ref().is_some_and(|edit| {
            !affected.is_disjoint(&self.affected(&edit.step))
        }) {
            return Err("Finish the affected pipeline intervention before retrying".into());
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
    fn edit_replaces_result_without_regenerating_ancestors_and_preserves_versions() {
        let mut run = Run::new(plan()).unwrap();
        let catalog = catalog();
        let first = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", first.attempt, items(&["a"])).unwrap();
        run.select("choose", items(&["a"])).unwrap();
        let views = run.begin("views", "images", &catalog).unwrap();
        run.complete("views", views.attempt, items(&["front"])).unwrap();
        run.approve("review").unwrap();
        let mesh = run.begin("mesh", "geometry", &catalog).unwrap();
        assert!(run.begin_intervention("views", Editor::User).is_err());
        run.complete("mesh", mesh.attempt, items(&["mesh-v1"])).unwrap();

        let edit = run.begin_intervention("views", Editor::User).unwrap();
        assert_eq!(edit.original, items(&["front"]));
        assert!(run.retry("concepts").is_err());
        assert!(run.begin_intervention("mesh", Editor::Agent).is_err());
        assert!(run.finish_intervention(edit.attempt, items(&["../bad"])).is_err());
        assert!(run.finish_intervention(edit.attempt, items(&["front"])).is_err());
        run.finish_intervention(edit.attempt, items(&["front-edited"])).unwrap();
        assert_eq!(run.state("choose"), Some(&State::Succeeded(items(&["a"]))));
        assert_eq!(run.ready(), vec![Ready::Review("review".into())]);
        assert_eq!(run.state("mesh"), Some(&State::Pending));
        assert_eq!(run.versions("mesh")[0].artifacts, items(&["mesh-v1"]));
        assert_eq!(run.versions("views")[1].origin, ResultOrigin::Edited(Editor::User));
        assert!(run.finish_intervention(edit.attempt, items(&["stale"])).is_err());

        run.approve("review").unwrap();
        let next = run.begin("mesh", "geometry", &catalog).unwrap();
        assert_eq!(next.inputs["reference"], json!(["front-edited"]));
        run.complete("mesh", next.attempt, items(&["mesh-v2"])).unwrap();
        let edit = run.begin_intervention("mesh", Editor::Agent).unwrap();
        run.finish_intervention(edit.attempt, items(&["mesh-v3"])).unwrap();
        assert_eq!(run.versions("mesh")[2].origin, ResultOrigin::Edited(Editor::Agent));
        let restore = run.begin_intervention("mesh", Editor::User).unwrap();
        run.restore_intervention(restore.attempt, 1).unwrap();
        assert_eq!(run.state("mesh"), Some(&State::Succeeded(items(&["mesh-v2"]))));
        assert_eq!(run.versions("mesh")[3].origin, ResultOrigin::Restored { version: 1 });
    }

    #[test]
    fn planned_edit_gate_can_pass_through_or_cancel_without_blocking_independent_work() {
        let mut plan = plan();
        plan.steps.insert(1, Step {
            id: "edit".into(), label: "External editor".into(), after: vec![],
            action: Action::Edit { from: "concepts".into() },
        });
        plan.steps[2].action = Action::Select { from: "edit".into(), min: 1, max: 1 };
        let mut independent = plan.steps[0].clone();
        independent.id = "independent".into();
        plan.steps.push(independent);
        let mut run = Run::new(plan).unwrap();
        let catalog = catalog();
        let first = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", first.attempt, items(&["a"])).unwrap();
        assert_eq!(run.ready(), vec![Ready::Edit("edit".into()), Ready::Generate("independent".into())]);
        let edit = run.begin_intervention("edit", Editor::User).unwrap();
        assert_eq!(run.ready(), vec![Ready::Generate("independent".into())]);
        let independent = run.begin("independent", "images", &catalog).unwrap();
        run.cancel_intervention(edit.attempt).unwrap();
        assert_eq!(run.ready(), vec![Ready::Edit("edit".into())]);
        let next = run.begin_intervention("edit", Editor::User).unwrap();
        assert!(run.cancel_intervention(edit.attempt).is_err());
        run.finish_intervention(next.attempt, items(&["a"])).unwrap();
        assert_eq!(run.versions("edit")[0].origin, ResultOrigin::PassedThrough);
        run.complete("independent", independent.attempt, items(&["other"])).unwrap();
        run.select("choose", items(&["a"])).unwrap();
        assert!(run.begin_intervention("choose", Editor::User).is_err());
        let edit = run.begin_intervention("edit", Editor::Agent).unwrap();
        // The view generation is not yet running and must remain blocked
        // even though the direct selection dependency is already complete.
        assert!(run.begin("views", "images", &catalog).is_err());
        run.cancel_intervention(edit.attempt).unwrap();
        assert!(run.begin("views", "images", &catalog).is_ok());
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
