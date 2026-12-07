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
const MAX_PLAN_REVISIONS: usize = 32;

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
    /// Portable installed-node graphs, scoped to this plan rather than a Compute registry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graph_templates: Vec<GraphTemplate>,
    /// Catalog snapshots are presentation/port metadata, never execution grants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registered_operations: Vec<crate::generation::Operation>,
    /// Proposed defaults; the trusted owner/runner authorizes automatic modes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub decision_modes: BTreeMap<String, DecisionMode>,
    /// Presentation-only contiguous modules; the runner still uses the DAG.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<PipelineModule>,
    #[serde(default, skip_serializing_if = "SharedContext::is_empty")]
    pub shared: SharedContext,
    /// Project-relative Markdown paths, designated once per consuming stage.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub documentation: BTreeMap<String,Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reference_paths: BTreeMap<String,Vec<String>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SharedContext {
    pub prompt: String,
    pub references: Vec<ProjectFileReference>,
}
impl SharedContext {
    pub fn is_empty(&self)->bool{self.prompt.is_empty()&&self.references.is_empty()}
    fn validate(&self)->Result<(),String>{
        if self.prompt.len()>32768||self.prompt.chars().any(|c|c.is_control()&&!matches!(c,'\n'|'\t'))||self.references.len()>MAX_ARTIFACTS
            ||self.references.iter().any(|r|!r.valid())||self.references.iter().map(|r|&r.asset_id).collect::<BTreeSet<_>>().len()!=self.references.len(){return Err("Invalid shared pipeline context".into())} Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineModule {
    pub label: String,
    pub steps: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompositionLink {
    pub from: String,
    pub to: String,
    pub field: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CompositionOutput {
    pub step: String,
    pub label: String,
    pub kind: &'static str,
    pub media_types: Vec<String>,
    pub min: Option<usize>,
    pub max: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CompositionInput {
    pub step: String,
    pub step_label: String,
    pub field: String,
    pub label: String,
    pub kind: &'static str,
    pub media_types: Vec<String>,
    pub min: Option<usize>,
    pub max: Option<usize>,
}

/// A template exposes bounded controls and maps them to exact node inputs.
/// The Compute still validates the fully resolved installed-node graph.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphTemplate {
    pub operation: crate::generation::Operation,
    pub graph: Value,
    /// Exact custom workflow from the quick-generation editor. Revalidated by
    /// Compute on every dispatch; unlike a portable graph, it has no bindings.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed_graph: bool,
    pub bindings: BTreeMap<String, Vec<GraphInput>>,
    /// Explicit integer controls that the owner can randomize, independent of node names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub randomize_fields: Vec<String>,
    /// Explicit variable counts: unused trailing slots are omitted, not filled with invented files.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset_min_counts: BTreeMap<String, u32>,
    /// A single STRING input accepting a JSON array of staged filenames.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_lists: Vec<String>,
    /// Per-input normalization target, applied after verification on Compute.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset_normalize_to: BTreeMap<String,String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphInput {
    pub node: String,
    pub input: String,
}

fn is_false(value:&bool)->bool{!*value}
impl GraphTemplate {
    pub fn catalog(&self) -> crate::generation::Catalog {
        crate::generation::Catalog {
            schema_version: crate::generation::SCHEMA_VERSION,
            tabs: vec![crate::generation::Tab { id: "pipeline".into(), label: "Pipeline".into(), operations: vec![self.operation.clone()] }],
        }
    }

    pub fn asset_bounds(&self, id:&str)->Option<(usize,usize)>{
        let field=self.operation.fields.iter().find(|f|f.id==id)?;
        let crate::generation::Control::Assets{max_count,..}=&field.control else{return None};
        Some((self.asset_min_counts.get(id).copied().unwrap_or_else(||if self.asset_lists.iter().any(|f|f==id){if field.required{1}else{0}}else{*max_count}) as usize,*max_count as usize))
    }
    pub fn validate(&self) -> Result<(), String> {
        self.catalog().validate()?;
        if self.fixed_graph{
            if !self.operation.fields.is_empty()||!self.bindings.is_empty()||!self.randomize_fields.is_empty()
                ||!self.asset_min_counts.is_empty()||!self.asset_lists.is_empty()||!self.asset_normalize_to.is_empty()
                ||!self.graph.is_object()||serde_json::to_vec(&self.graph).map_err(|e|e.to_string())?.len()>256*1024{
                return Err("Invalid fixed workflow template".into());
            }
            if crate::client_link::installed_graph(&self.graph){
                let nodes=self.graph["nodes"].as_object().filter(|n|!n.is_empty()&&n.len()<=128).ok_or("Invalid fixed graph nodes")?;
                let outputs=self.graph["outputs"].as_array().filter(|v|!v.is_empty()&&v.len()<=32).ok_or("Invalid fixed graph outputs")?;
                let mut media=BTreeSet::new();
                for output in outputs{
                    let node=output["node"].as_str().ok_or("Missing output node")?;
                    let ty=output["media_type"].as_str().ok_or("Missing output type")?;
                    let ext=output["extension"].as_str().ok_or("Missing output extension")?;
                    if !nodes.contains_key(node)||!crate::generation::artifact_format(ty,ext){return Err("Invalid fixed graph output".into())}
                    media.insert(ty);
                }
                if media!=self.operation.output_media_types.iter().map(String::as_str).collect::<BTreeSet<_>>(){return Err("Fixed graph output types differ".into())}
                crate::client_link::graph_asset_sources(&self.graph)?;
                crate::client_link::graph_asset_normalizations(&self.graph)?;
            }else if self.operation.output_media_types!=["image/png"]||self.graph.get("policy").is_some(){
                return Err("Invalid restricted checkpoint workflow".into())
            }
            return Ok(())
        }
        let root = self.graph.as_object().ok_or("Expected graph template envelope")?;
        if self.graph["policy"] != crate::client_link::INSTALLED_GRAPH_POLICY
            || root.keys().any(|k| !matches!(k.as_str(), "policy" | "nodes" | "outputs"))
            || serde_json::to_vec(&self.graph).map_err(|e| e.to_string())?.len() > 256 * 1024 {
            return Err("Invalid installed graph template; do not include concrete assets".into());
        }
        let nodes = self.graph["nodes"].as_object().filter(|n| !n.is_empty() && n.len() <= 128).ok_or("Invalid graph template nodes")?;
        let outputs = self.graph["outputs"].as_array().filter(|o| !o.is_empty() && o.len() <= 32).ok_or("Missing graph template outputs")?;
        let mut media = BTreeSet::new();
        for output in outputs {
            let node = output["node"].as_str().ok_or("Missing output node")?;
            let ty = output["media_type"].as_str().ok_or("Missing output media type")?;
            let ext = output["extension"].as_str().ok_or("Missing output extension")?;
            if !nodes.contains_key(node) || !crate::generation::artifact_format(ty, ext) {
                return Err("Invalid graph template output".into());
            }
            media.insert(ty);
        }
        if media != self.operation.output_media_types.iter().map(String::as_str).collect::<BTreeSet<_>>() {
            return Err("Graph template output media types differ from operation".into());
        }
        if self.bindings.len() != self.operation.fields.len() { return Err("Every graph field needs a binding".into()); }
        if self.randomize_fields.iter().collect::<BTreeSet<_>>().len() != self.randomize_fields.len()
            || self.randomize_fields.iter().any(|id| !self.operation.fields.iter().any(|f|
                &f.id == id && matches!(&f.control, crate::generation::Control::Integer { .. }))) {
            return Err("Randomize controls must be declared integer fields".into());
        }
        if self.asset_lists.iter().collect::<BTreeSet<_>>().len()!=self.asset_lists.len()
            || self.asset_lists.iter().any(|id|self.asset_bounds(id).is_none())
            || self.asset_min_counts.iter().any(|(id,min)|self.asset_bounds(id).is_none_or(|(_,max)|*min as usize>max)
                || (*min==0&&self.operation.fields.iter().any(|f|f.id==*id&&f.required))){
            return Err("Invalid asset count or collection declaration".into());
        }
        if self.asset_normalize_to.iter().any(|(id,target)|{
            let Some(crate::generation::Control::Assets{media_types,..})=self.operation.fields.iter().find(|f|f.id==*id).map(|f|&f.control) else{return true};
            crate::generation::normalization_extension(target).is_none()||media_types.iter().any(|m|m.split_once('/').map(|x|x.0)!=target.split_once('/').map(|x|x.0))
        }){return Err("Invalid media normalization declaration".into());}
        let mut targets = BTreeSet::new();
        for field in &self.operation.fields {
            let bindings = self.bindings.get(&field.id).ok_or("Missing graph field binding")?;
            let count = match &field.control {
                crate::generation::Control::Assets { max_count, .. } => if self.asset_lists.contains(&field.id){1}else{*max_count as usize},
                _ => bindings.len(),
            };
            if bindings.is_empty() || bindings.len() != count || count > crate::client_link::GENERATION_UPLOAD_MAX_COUNT {
                return Err("Graph asset fields require one target per ordered artifact; scalar fields require bounded targets".into());
            }
            for target in bindings {
                if !token(&target.node) || !bounded_text(&target.input, 256)
                    || !targets.insert((&target.node, &target.input))
                    || nodes.get(&target.node).and_then(|n| n["inputs"].get(&target.input)).is_none() {
                    return Err("Invalid or duplicate graph input target".into());
                }
            }
        }
        Ok(())
    }

    /// The caller resolves source receipts; no literal artifact IDs or paths
    /// are accepted as pipeline asset bindings.
    pub fn materialize(&self, values: &Map<String, Value>, assets: &Map<String, Value>) -> Result<Value, String> {
        self.validate()?;
        let values = self.operation.normalize_inputs(values)?;
        if self.fixed_graph{
            if !values.is_empty()||!assets.is_empty(){return Err("Fixed workflow cannot accept additional bindings".into())}
            return Ok(self.graph.clone())
        }
        let mut graph = self.graph.clone();
        let mut used = BTreeSet::new();
        let mut normalizations=Map::new();
        let mut normalization_intents=BTreeMap::<String,Option<&str>>::new();
        for field in &self.operation.fields {
            let empty=Value::Array(vec![]);
            let value=match values.get(&field.id){
                Some(value)=>value,
                None if self.asset_bounds(&field.id).is_some_and(|(min,_)|min==0)=>&empty,
                None if self.asset_bounds(&field.id).is_some()=>return Err("Missing required asset input".into()),
                None=>continue,
            };
            let targets = &self.bindings[&field.id];
            let assigned = if matches!(&field.control, crate::generation::Control::Assets { .. }) {
                let (min,max)=self.asset_bounds(&field.id).ok_or("Missing asset bounds")?;
                let items = value.as_array().filter(|items| (min..=max).contains(&items.len())).ok_or("Graph asset count outside declared bounds")?;
                let mut assigned = Vec::new();
                for item in items {
                    let id = item.as_str().ok_or("Invalid artifact ID")?;
                    if !assets.contains_key(id) { return Err("Missing verified graph asset origin".into()); }
                    let intent=self.asset_normalize_to.get(&field.id).map(String::as_str);
                    if normalization_intents.insert(id.to_owned(),intent).is_some_and(|previous|previous!=intent){return Err("Conflicting normalization for shared asset".into());}
                    if let Some(target)=self.asset_normalize_to.get(&field.id){
                        let media=assets[id]["format"]["media_type"].as_str().ok_or("Missing source media type")?;
                        if !crate::generation::normalization_allowed(media,target){return Err("Incompatible normalization source".into());}
                        if normalizations.get(id).is_some_and(|old|old.as_str()!=Some(target.as_str())){return Err("Conflicting normalization target".into());}
                        normalizations.insert(id.into(),Value::String(target.clone()));
                    }
                    used.insert(id.to_owned());
                    assigned.push(serde_json::json!({"lyra_asset": id}));
                }
                if self.asset_lists.contains(&field.id){
                    vec![serde_json::json!({"lyra_asset_list":items})]
                }else{assigned}
            } else { vec![value.clone(); targets.len()] };
            let count=assigned.len();
            for (target, value) in targets.iter().zip(assigned) {
                graph["nodes"][&target.node]["inputs"][&target.input] = value;
            }
            // Optional slots must actually be optional in the live Compute
            // schema. Final validation rejects a missing required loader input.
            for target in targets.iter().skip(count){
                graph["nodes"][&target.node]["inputs"].as_object_mut().ok_or("Invalid inputs")?.remove(&target.input);
            }
        }
        if used.len() != assets.len() { return Err("Unused verified graph asset".into()); }
        // A portable template's declared outputs are its execution contract.
        // ComfyUI exports can contain unused editor branches. Remove only
        // unreachable nodes with no exposed input; never discard an owner's
        // parameter or declared output to make an invalid graph pass.
        let mut pending=graph["outputs"].as_array().ok_or("Missing outputs")?.iter()
            .map(|o|o["node"].as_str().ok_or("Missing output node").map(str::to_owned))
            .collect::<Result<Vec<_>,_>>()?;
        let nodes=graph["nodes"].as_object_mut().ok_or("Missing nodes")?;
        let mut reachable=BTreeSet::new();
        while let Some(id)=pending.pop(){
            if !reachable.insert(id.clone()){continue}
            let inputs=nodes.get(&id).and_then(|n|n["inputs"].as_object()).ok_or_else(||format!("Missing graph node or inputs: {id}"))?;
            for value in inputs.values(){
                if let Some(pair)=value.as_array().filter(|a|a.len()==2&&a[1].as_u64().is_some()){
                    if let Some(source)=pair[0].as_str(){pending.push(source.to_owned());}
                }
            }
        }
        let disconnected=self.bindings.values().flatten().filter(|target|!reachable.contains(&target.node))
            .map(|target|format!("{}.{}",target.node,target.input)).collect::<Vec<_>>();
        if !disconnected.is_empty(){return Err(format!("Disconnected graph input bindings: {}",disconnected.join(", ")));}
        nodes.retain(|id,_|reachable.contains(id));
        for node in graph["nodes"].as_object_mut().ok_or("Missing nodes")?.values_mut() {
            node.as_object_mut().ok_or("Invalid node")?.remove("_meta");
        }
        if !assets.is_empty() { graph["assets"] = Value::Object(assets.clone()); }
        if !normalizations.is_empty(){graph["normalizations"]=Value::Object(normalizations);}
        crate::client_link::graph_asset_normalizations(&graph)?;
        if serde_json::to_vec(&graph).map_err(|e| e.to_string())?.len() > 256 * 1024 {
            return Err("Resolved graph exceeds Compute graph limit".into());
        }
        Ok(graph)
    }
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
    /// Offline Client-native sandbox, with only staged input and output files.
    Terminal {
        command: String,
        #[serde(default)]
        from: Vec<String>,
        outputs: Vec<TerminalOutput>,
        #[serde(default = "terminal_default_timeout")]
        timeout_secs: u64,
    },
    /// An ordinary Client-owned agent task, not a generator provider call.
    Agent {
        target: AgentTarget,
        access: AgentAccess,
        instruction: String,
        #[serde(default)]
        from: Vec<String>,
        output: AgentOutput,
    },
    Select {
        from: String,
        min: usize,
        max: usize,
    },
    Review {
        from: String,
    },
    /// Explicit owner publication of exactly one original artifact to an approved project root.
    Export { from: String },
    /// Explicit checkpoint for a user or an authorized agent to edit a result.
    Edit {
        from: String,
    },
}

fn terminal_default_timeout()->u64{300}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalOutput {
    pub name:String,
    pub media_type:String,
}
impl TerminalOutput{
    pub fn extension(&self)->Option<&str>{
        let (stem,ext)=self.name.rsplit_once('.')?;
        if stem.is_empty()||stem.starts_with('.')||!stem.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-')||self.name.len()>128{return None}
        // Portable names, including on Windows.
        let upper=stem.to_ascii_uppercase();
        if matches!(upper.as_str(),"CON"|"PRN"|"AUX"|"NUL")||((upper.starts_with("COM")||upper.starts_with("LPT"))&&upper.len()==4&&upper.as_bytes()[3].is_ascii_digit()){return None}
        crate::generation::artifact_format(&self.media_type,ext).then_some(ext)
    }
}
pub fn terminal_definition_valid(command:&str,from:&[String],outputs:&[TerminalOutput],timeout_secs:u64)->bool{
    bounded_text(command,4000)&&!command.contains('\0')&&(1..=86400).contains(&timeout_secs)
        &&from.len()<=MAX_STEPS&&from.iter().all(|s|token(s))&&from.iter().collect::<BTreeSet<_>>().len()==from.len()
        &&!outputs.is_empty()&&outputs.len()<=MAX_ARTIFACTS&&outputs.iter().all(|o|o.extension().is_some())
        &&outputs.iter().map(|o|o.name.to_ascii_lowercase()).collect::<BTreeSet<_>>().len()==outputs.len()
}

/// Control of creative decisions, not execution or permission approvals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionMode {
    #[default]
    Manual,
    Orchestrator,
    Lyra,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionKind {
    Select { min: usize, max: usize },
    Review,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionTicket {
    pub step: String,
    pub attempt: u32,
    pub mode: DecisionMode,
    pub kind: DecisionKind,
    pub artifacts: Vec<Artifact>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Select(Vec<Artifact>),
    Approve,
    RequestChanges(String),
}

/// Resolve the actual model through existing project routing and grants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTarget {
    Orchestrator,
    Worker,
}

/// This is a requested scope ceiling, never a permission grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAccess {
    Inspect,
    Work,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutput {
    /// Forward the existing artifacts after successful inspection.
    PassThrough,
    /// Return newly staged or explicitly retained artifacts.
    Artifacts,
    /// Report completion; no artifact output. Use an after edge for ordering.
    Completion,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Binding {
    Literal { value: Value },
    /// Explicit semantic input designation; never inferred from arbitrary field names.
    SharedPrompt { #[serde(default)] suffix: String },
    SharedReferences { #[serde(default)] extra: Vec<ProjectFileReference> },
    Artifacts { from: String },
    /// A concrete successful version of this very step. Not a DAG dependency.
    /// Only owner revision of an existing run may choose historical artifacts.
    PreviousResult { version: usize, assets: Vec<String> },
    /// Approved project-relative source files, pinned to verified bytes.
    /// Empty is an intentionally unconfigured owner input, not a path fallback.
    ProjectFiles { files: Vec<ProjectFileReference> },
    /// Use the current successful Agent result's text, never an old result
    /// from an invalidated step. The destination must be a text field.
    Summary { from: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFileReference {
    pub asset_id: String,
    pub source: crate::client_link::ProjectGraphAsset,
}

impl ProjectFileReference {
    pub fn valid(&self) -> bool {
        self.asset_id.len() == 64 && self.asset_id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && crate::client_link::valid_project_graph_file(&self.source)
    }
}

impl Step {
    fn dependencies(&self) -> BTreeSet<&str> {
        let mut deps: BTreeSet<_> = self.after.iter().map(String::as_str).collect();
        match &self.action {
            Action::Generate { inputs, .. } => {
                for input in inputs.values() {
                    if let Binding::Artifacts { from } | Binding::Summary { from } = input { deps.insert(from.as_str()); }
                }
            }
            Action::Agent { from, .. } | Action::Terminal { from, .. } => { deps.extend(from.iter().map(String::as_str)); }
            Action::Select { from, .. } | Action::Review { from } | Action::Edit { from } | Action::Export { from } => { deps.insert(from.as_str()); }
        }
        deps
    }
}

/// Portable paths only. Actual root and regular-file checks are Client-owned.
pub fn valid_documentation_path(path:&str)->bool{
    !path.is_empty()&&path.len()<=512&&!path.contains(['\\',':'])&&!path.chars().any(char::is_control)
        &&path.split('/').all(|part|!part.is_empty()&&!part.starts_with('.')&&!part.ends_with(['.',' ']))
}
impl Plan {
    pub fn documentation_paths(&self,step:&str)->&[String]{
        self.documentation.get(step).map(Vec::as_slice).unwrap_or_default()
    }
    pub fn reference_paths(&self,step:&str)->&[String]{
        self.reference_paths.get(step).map(Vec::as_slice).unwrap_or_default()
    }
    pub fn dynamic_reference_field(&self,step:&str)->Option<&str>{
        let Action::Generate{operation,revision,inputs,..}=&self.steps.iter().find(|s|s.id==step)?.action else{return None};
        let template=self.graph_template(operation,revision)?;
        let mut fields=inputs.iter().filter(|(key,b)|matches!(b,Binding::SharedReferences{..})&&template.operation.fields.iter().any(|f|f.id.as_str()==key.as_str()&&matches!(&f.control,crate::generation::Control::Assets{media_types,..} if crate::generation::asset_media_matches(media_types,"image/png")||crate::generation::asset_media_matches(media_types,"image/jpeg")||crate::generation::asset_media_matches(media_types,"image/webp")))).map(|(key,_)|key.as_str());
        let field=fields.next()?;if fields.next().is_some(){None}else{Some(field)}
    }
    pub fn effective_stage_binding(&self,step:&str,field:&str,binding:&Binding,dynamic:&[ProjectFileReference])->Result<Binding,String>{
        let mut effective=self.effective_binding(binding)?;
        if !self.reference_paths(step).is_empty()&&self.dynamic_reference_field(step)==Some(field){
            let Binding::ProjectFiles{files}=&mut effective else{return Err("Invalid dynamic reference binding".into())};
            for pin in dynamic{
                if !pin.valid()||pin.source.root_id!="primary"||!valid_documentation_path(&pin.source.path)||!pin.source.format.media_type.starts_with("image/")||!self.reference_paths(step).iter().any(|path|pin.source.path==*path||pin.source.path.strip_prefix(path.as_str()).is_some_and(|rest|rest.starts_with('/'))){return Err("Invalid dynamic reference snapshot".into())}
                if !files.iter().any(|old|old.asset_id==pin.asset_id){files.push(pin.clone());}
            }
        }
        Ok(effective)
    }
    pub fn documentation_field(&self,step:&str)->Option<&str>{
        let Action::Generate{inputs,..}=&self.steps.iter().find(|s|s.id==step)?.action else{return None};
        let mut fields=inputs.iter().filter(|(_,b)|matches!(b,Binding::SharedPrompt{..})).map(|(key,_)|key.as_str());
        let field=fields.next()?;if fields.next().is_some(){None}else{Some(field)}
    }
    pub fn effective_binding(&self,binding:&Binding)->Result<Binding,String>{
        Ok(match binding{
            Binding::SharedPrompt{suffix}=>{
                let value=if self.shared.prompt.trim().is_empty(){suffix.clone()}else if suffix.trim().is_empty(){self.shared.prompt.clone()}else{format!("{}\n\n{}",self.shared.prompt,suffix)};
                Binding::Literal{value:Value::String(value)}
            },
            Binding::SharedReferences{extra}=>{
                let mut files=self.shared.references.clone();
                for pin in extra{
                    if let Some(old)=files.iter().find(|f|f.asset_id==pin.asset_id){
                        if serde_json::to_value(old).map_err(|e|e.to_string())?!=serde_json::to_value(pin).map_err(|e|e.to_string())?{return Err("Conflicting shared reference identity".into())}
                    }else{files.push(pin.clone());}
                }
                Binding::ProjectFiles{files}
            },
            _=>binding.clone(),
        })
    }
    pub fn operation_schema(&self,operation:&str,revision:&str)->Option<&crate::generation::Operation>{
        self.graph_template(operation,revision).map(|t|&t.operation)
            .or_else(||self.registered_operations.iter().find(|o|o.id==operation&&o.revision==revision))
    }
    pub fn has_fixed_asset_pins(&self)->bool{
        self.graph_templates.iter().any(|t|t.fixed_graph&&crate::client_link::graph_asset_sources(&t.graph).is_ok_and(|assets|!assets.is_empty()))
    }
    /// Typed ports are derived from real portable operation fields. Unknown
    /// registered operation schemas are deliberately not guessed.
    pub fn composition_outputs(&self)->Vec<CompositionOutput>{
        let mut outputs=BTreeMap::<String,CompositionOutput>::new();
        for step in &self.steps{
            let port=match &step.action{
                Action::Generate{operation,revision,..}=>self.operation_schema(operation,revision).map(|op|CompositionOutput{
                    step:step.id.clone(),label:step.label.clone(),kind:"artifacts",media_types:op.output_media_types.clone(),min:None,max:None,
                }),
                Action::Terminal{outputs:files,..}=>Some(CompositionOutput{
                    step:step.id.clone(),label:step.label.clone(),kind:"artifacts",media_types:files.iter().map(|o|o.media_type.clone()).collect::<BTreeSet<_>>().into_iter().collect(),min:Some(files.len()),max:Some(files.len()),
                }),
                Action::Select{from,min,max}=>outputs.get(from).filter(|p|p.kind=="artifacts").cloned().map(|mut p|{p.min=Some(*min);p.max=Some(*max);p}),
                Action::Review{from}=>outputs.get(from).filter(|p|p.kind=="artifacts").cloned(),
                Action::Agent{output:AgentOutput::Completion,..}=>Some(CompositionOutput{
                    step:step.id.clone(),label:step.label.clone(),kind:"summary",media_types:vec![],min:None,max:None,
                }),
                Action::Agent{output:AgentOutput::PassThrough,from,..} if from.len()==1=>outputs.get(&from[0]).filter(|p|p.kind=="artifacts").cloned(),
                _=>None,
            };
            if let Some(mut port)=port{port.step=step.id.clone();port.label=step.label.clone();outputs.insert(step.id.clone(),port);}
        }
        self.steps.iter().filter_map(|s|outputs.remove(&s.id)).collect()
    }
    pub fn composition_inputs(&self)->Vec<CompositionInput>{
        let mut ports=Vec::new();
        for step in &self.steps{
            let Action::Generate{operation,revision,inputs,..}=&step.action else{continue};
            let Some(op)=self.operation_schema(operation,revision) else{continue};
            for field in &op.fields{
                // Only externally supplied fields, not internal dependencies.
                if matches!(inputs.get(&field.id),Some(Binding::Artifacts{..}|Binding::Summary{..}|Binding::PreviousResult{..}|Binding::SharedPrompt{..}|Binding::SharedReferences{..})){continue}
                let (kind,media_types,min,max)=match &field.control{
                    crate::generation::Control::Assets{media_types,max_count}=>{
                        let (min,max)=self.graph_template(operation,revision).and_then(|t|t.asset_bounds(&field.id)).unwrap_or((1,*max_count as usize));
                        ("artifacts",media_types.clone(),Some(min),Some(max))
                    },
                    crate::generation::Control::Text{..}=>("summary",vec![],None,None),
                    _=>continue,
                };
                ports.push(CompositionInput{step:step.id.clone(),step_label:step.label.clone(),field:field.id.clone(),label:field.label.clone(),kind,media_types,min,max});
            }
        }
        ports
    }
    /// Append a snapshot without changing any existing IDs or definitions.
    /// The new module receives its own namespace for steps, portable operation
    /// IDs and source aliases. No runtime receipts or permissions are copied.
    pub fn compose(&self,right:&Plan,link:&CompositionLink,revision:&str,label:&str)->Result<(Plan,BTreeMap<String,String>),String>{
        self.validate()?;right.validate()?;
        if !right.shared.references.is_empty(){return Err("Appended shared references must be portable".into())}
        if right.has_fixed_asset_pins(){return Err("Appended templates cannot contain fixed asset pins".into())}
        if !token(revision)||revision==self.revision||!bounded_text(label,256){return Err("Invalid composition revision or label".into())}
        let output=self.composition_outputs().into_iter().find(|p|p.step==link.from).ok_or("Unknown or untyped pipeline output")?;
        let input=right.composition_inputs().into_iter().find(|p|p.step==link.to&&p.field==link.field).ok_or("Unknown or internally connected pipeline input")?;
        if output.kind!=input.kind||output.media_types.iter().any(|m|!crate::generation::asset_media_matches(&input.media_types,m)){
            return Err("Incompatible pipeline port media types".into())
        }
        if output.min.zip(input.max).is_some_and(|(a,b)|a>b)||output.max.zip(input.min).is_some_and(|(a,b)|a<b){
            return Err("Incompatible pipeline port counts".into())
        }
        if right.steps.iter().any(|s|matches!(&s.action,Action::Generate{inputs,..}
            if inputs.values().any(|b|matches!(b,Binding::PreviousResult{..})||matches!(b,Binding::ProjectFiles{files} if !files.is_empty())||matches!(b,Binding::SharedReferences{extra} if !extra.is_empty())))){
            return Err("Appended modules must be portable templates".into());
        }
        if right.steps.iter().any(|s|matches!(&s.action,Action::Generate{operation,revision,..}
            if right.graph_template(operation,revision).is_none()&&self.graph_templates.iter().any(|t|t.operation.id==*operation))){
            return Err("Registered operation conflicts with an existing portable operation".into());
        }
        let mut next=self.clone();
        // Preserve the outer context; only adopt the right default if the left
        // has no prompt consumers, so appending cannot change prior results.
        if next.shared.prompt.is_empty()&&!self.steps.iter().any(|s|matches!(&s.action,Action::Generate{inputs,..} if inputs.values().any(|b|matches!(b,Binding::SharedPrompt{..})))){next.shared.prompt=right.shared.prompt.clone();}
        for op in &right.registered_operations{
            if let Some(old)=next.registered_operations.iter().find(|o|o.id==op.id&&o.revision==op.revision){
                if serde_json::to_value(old).map_err(|e|e.to_string())?!=serde_json::to_value(op).map_err(|e|e.to_string())?{return Err("Conflicting registered operation schemas".into())}
            }else{next.registered_operations.push(op.clone());}
        }
        let prefix=(0..=MAX_STEPS).map(|i|format!("module{i}-")).find(|p|{
            !self.steps.iter().any(|s|s.id.starts_with(p.as_str()))
            &&!self.graph_templates.iter().any(|t|t.operation.id.starts_with(p.as_str()))
            &&!self.steps.iter().chain(right.steps.iter()).any(|s|matches!(&s.action,Action::Generate{source,operation,..} if source.starts_with(p.as_str())||operation.starts_with(p.as_str())))
        }).ok_or("No free module namespace")?;
        let ids:BTreeMap<_,_>=right.steps.iter().enumerate().map(|(i,s)|(s.id.clone(),format!("{prefix}s{i}"))).collect();
        let mut operations=BTreeMap::new();
        for (i,t) in right.graph_templates.iter().enumerate(){
            let mut t=t.clone();
            let id=format!("{prefix}op{i}");
            operations.insert(t.operation.id.clone(),id.clone());t.operation.id=id;
            next.graph_templates.push(t);
        }
        let mut sources=BTreeMap::new();
        // Preserve the module boundary: a later module must not skip the
        // earlier module's pending Review, Export or other owner gates.
        let consumed:BTreeSet<_>=self.steps.iter().flat_map(|s|s.dependencies()).collect();
        let terminals:Vec<_>=self.steps.iter().filter(|s|!consumed.contains(s.id.as_str())).map(|s|s.id.clone()).collect();
        for step in &right.steps{
            let mut copy=step.clone();
            copy.id=ids[&step.id].clone();
            copy.after=step.after.iter().map(|id|ids[id].clone()).collect();
            // The chosen output is also an entry gate for independent roots.
            if step.dependencies().is_empty(){
                copy.after.extend(terminals.iter().cloned());
                if !copy.after.contains(&link.from){copy.after.push(link.from.clone());}
            }
            match &mut copy.action{
                Action::Generate{source,operation,inputs,..}=>{
                    let index=sources.len();
                    *source=sources.entry(source.clone()).or_insert_with(||format!("{prefix}source{index}")).clone();
                    if let Some(id)=operations.get(operation){*operation=id.clone();}
                    for binding in inputs.values_mut(){
                        if let Binding::Artifacts{from}|Binding::Summary{from}=binding{*from=ids[from.as_str()].clone();}
                    }
                    if step.id==link.to{
                        inputs.insert(link.field.clone(),if output.kind=="summary"{Binding::Summary{from:link.from.clone()}}else{Binding::Artifacts{from:link.from.clone()}});
                    }
                },
                Action::Agent{from,..}|Action::Terminal{from,..}=>{*from=from.iter().map(|id|ids[id].clone()).collect();}
                Action::Select{from,..}|Action::Review{from}|Action::Export{from}|Action::Edit{from}=>{*from=ids[from.as_str()].clone();}
            }
            next.steps.push(copy);
        }
        for (id,paths) in &right.documentation{next.documentation.insert(ids[id].clone(),paths.clone());}
        for (id,paths) in &right.reference_paths{next.reference_paths.insert(ids[id].clone(),paths.clone());}
        for (id,mode) in &right.decision_modes{next.decision_modes.insert(ids[id].clone(),*mode);}
        if next.modules.is_empty(){next.modules.push(PipelineModule{label:self.label.clone(),steps:self.steps.iter().map(|s|s.id.clone()).collect()});}
        if right.modules.is_empty(){next.modules.push(PipelineModule{label:right.label.clone(),steps:right.steps.iter().map(|s|ids[&s.id].clone()).collect()});}
        else{next.modules.extend(right.modules.iter().map(|m|PipelineModule{label:m.label.clone(),steps:m.steps.iter().map(|id|ids[id].clone()).collect()}));}
        next.revision=revision.into();next.label=label.into();
        next.validate()?;
        Ok((next,sources))
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_PLAN { return Err("Pipeline plan too large".into()); }
        let plan: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn graph_template(&self, operation: &str, revision: &str) -> Option<&GraphTemplate> {
        self.graph_templates.iter().find(|t| t.operation.id == operation && t.operation.revision == revision)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.shared.validate()?;
        if self.schema_version != VERSION || !token(&self.id) || !token(&self.revision)
            || !bounded_text(&self.label, 256) || self.steps.is_empty() || self.steps.len() > MAX_STEPS
            || serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > MAX_PLAN {
            return Err("Invalid pipeline plan".into());
        }
        if !self.modules.is_empty()&&(self.modules.len()>MAX_STEPS
            ||self.modules.iter().any(|m|!bounded_text(&m.label,256)||m.steps.is_empty())
            ||!self.modules.iter().flat_map(|m|m.steps.iter()).eq(self.steps.iter().map(|s|&s.id))){
            return Err("Pipeline modules must partition steps in order".into());
        }
        if self.decision_modes.len() > MAX_STEPS || self.decision_modes.keys().any(|id|
            !self.steps.iter().any(|s| &s.id == id && matches!(&s.action, Action::Select { .. } | Action::Review { .. }))) {
            return Err("Invalid pipeline decision mode target".into());
        }
        if self.documentation.len()>MAX_STEPS||self.documentation.iter().any(|(id,paths)|{
            paths.is_empty()||paths.len()>16||paths.iter().any(|path|!valid_documentation_path(path))
                ||paths.iter().collect::<BTreeSet<_>>().len()!=paths.len()
                ||!self.steps.iter().any(|s|s.id==*id&&(self.documentation_field(id).is_some()
                    ||matches!(&s.action,Action::Agent{target:AgentTarget::Worker,..})))
        }){return Err("Documentation requires relative paths and a worker Agent or a Generate stage with one shared prompt field".into())}
        if self.reference_paths.len()>MAX_STEPS||self.reference_paths.iter().any(|(id,paths)|paths.is_empty()||paths.len()>16||paths.iter().any(|p|!valid_documentation_path(p))||paths.iter().collect::<BTreeSet<_>>().len()!=paths.len()||self.dynamic_reference_field(id).is_none()){
            return Err("Dynamic references require relative paths and one shared image input in a portable Generate stage".into())
        }
        let mut template_ids = BTreeSet::new();
        if self.graph_templates.len() > MAX_STEPS { return Err("Too many graph templates".into()); }
        for template in &self.graph_templates {
            template.validate()?;
            if !template_ids.insert(template.operation.id.as_str()) { return Err("Duplicate graph template operation".into()); }
        }
        if self.registered_operations.len()>MAX_STEPS{return Err("Too many registered operation schemas".into())}
        let mut registered=BTreeSet::new();
        for op in &self.registered_operations{
            crate::generation::Catalog{schema_version:crate::generation::SCHEMA_VERSION,tabs:vec![crate::generation::Tab{id:"pipeline".into(),label:"Pipeline".into(),operations:vec![op.clone()]}]}.validate()?;
            if template_ids.contains(op.id.as_str())||!registered.insert((&op.id,&op.revision)){return Err("Conflicting registered operation schema".into())}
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
                    if template_ids.contains(operation.as_str()) && self.graph_template(operation, revision).is_none() {
                        return Err("Pipeline graph template revision unavailable".into());
                    }
                    for (field, binding) in inputs {
                        if matches!(binding,Binding::SharedPrompt{..}){
                            let Some(crate::generation::Control::Text{max_length,..})=self.operation_schema(operation,revision).and_then(|op|op.fields.iter().find(|f|f.id==*field)).map(|f|&f.control) else{return Err("Shared prompt requires a declared text field".into())};
                            let Binding::Literal{value}=self.effective_binding(binding)? else{unreachable!()};
                            if value.as_str().is_none_or(|s|s.chars().count()>*max_length as usize){return Err("Shared prompt exceeds field limit".into())}
                        }
                        let effective=self.effective_binding(binding)?;
                        let binding=&effective;
                        if let Binding::ProjectFiles { files } = binding {
                            let Some(template) = self.graph_template(operation, revision) else {
                                return Err("Project file inputs require a portable graph template".into());
                            };
                            let Some(crate::generation::Control::Assets { media_types, .. }) =
                                template.operation.fields.iter().find(|f| f.id == *field).map(|f| &f.control) else {
                                return Err("Project file binding requires an asset field".into());
                            };
                            // An incomplete selection can be saved. Readiness and begin still enforce the minimum.
                            if !template.asset_bounds(field).is_some_and(|(_,max)|files.len()<=max)
                                || files.iter().any(|f| !f.valid() || !crate::generation::asset_media_matches(media_types,&f.source.format.media_type))
                                || files.iter().map(|f| &f.asset_id).collect::<BTreeSet<_>>().len() != files.len() {
                                return Err("Invalid project file inputs or asset count".into());
                            }
                        }
                        if let Binding::PreviousResult {version,assets} = binding {
                            let template=self.graph_template(operation,revision).ok_or("Previous results require a portable graph template")?;
                            if *version>=MAX_RESULT_VERSIONS||assets.is_empty()
                                || !template.asset_bounds(field).is_some_and(|(min,max)|(min..=max).contains(&assets.len()))
                                || assets.iter().any(|id|id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)))
                                || assets.iter().collect::<BTreeSet<_>>().len()!=assets.len(){
                                return Err("Invalid previous-result selection or field".into());
                            }
                        }
                        if let Binding::Summary { from } = binding {
                            if !self.steps.iter().any(|s| s.id == *from && matches!(&s.action, Action::Agent { .. })) {
                                return Err("Summary binding requires an earlier Agent step".into());
                            }
                        }
                    }
                }
                Action::Terminal{command,from,outputs,timeout_secs} if !terminal_definition_valid(command,from,outputs,*timeout_secs)=>{
                    return Err("Invalid terminal command, deadline, dependencies or output names".into());
                },
                Action::Agent { access, instruction, from, output, .. } => {
                    if !bounded_text(instruction, 32768) || from.len() > MAX_STEPS
                        || from.iter().collect::<BTreeSet<_>>().len() != from.len()
                        || (*output == AgentOutput::PassThrough && from.is_empty())
                        || (*access == AgentAccess::Inspect && *output == AgentOutput::Artifacts) {
                        return Err("Invalid pipeline agent task".into());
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
    Cancelled,
    ChangesRequested(String),
    /// A previously dispatched work agent may have changed the project.
    ReplayRequired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ready {
    Generate(String),
    Terminal(String),
    Agent(String),
    Select(String),
    Review(String),
    Edit(String),
    Export(String),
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
    Exported,
    AgentCompleted { target: AgentTarget },
    Selected,
    Approved,
    AutoSelected(DecisionMode),
    AutoApproved(DecisionMode),
    Edited(Editor),
    PassedThrough,
    Restored { version: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultVersion {
    pub artifacts: Vec<Artifact>,
    pub origin: ResultOrigin,
    pub summary: Option<String>,
    /// Revision in which this step definition last changed.
    pub definition_revision: String,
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

#[derive(Clone, Debug)]
pub struct AgentDispatch {
    pub target: AgentTarget,
    pub access: AgentAccess,
    pub instruction: String,
    /// Immutable staged input identities grouped by producing step.
    pub inputs: BTreeMap<String, Vec<Artifact>>,
    pub output: AgentOutput,
    pub attempt: u32,
}

pub struct Run {
    plan: Plan,
    states: BTreeMap<String, State>,
    next_attempt: u32,
    versions: BTreeMap<String, Vec<ResultVersion>>,
    intervention: Option<Intervention>,
    dispatched_work: BTreeSet<String>,
    decision_modes: BTreeMap<String, DecisionMode>,
    decisions: BTreeMap<String, DecisionTicket>,
    paused: bool,
    cancellation_requests: BTreeMap<String, u32>,
    previous_plans: Vec<Plan>,
    definition_revisions: BTreeMap<String, String>,
}

fn valid_artifacts(artifacts: &[Artifact]) -> bool {
    !artifacts.is_empty() && artifacts.len() <= MAX_ARTIFACTS
        && artifacts.iter().all(|a| token(&a.0))
        && artifacts.iter().map(|a| &a.0).collect::<BTreeSet<_>>().len() == artifacts.len()
}

impl Run {
    pub fn new(plan: Plan) -> Result<Self, String> {
        plan.validate()?;
        if plan.steps.iter().any(|s|matches!(&s.action,Action::Generate{inputs,..}
            if inputs.values().any(|b|matches!(b,Binding::PreviousResult{..})))){
            return Err("A new pipeline cannot reference historical results".into());
        }
        let states = plan.steps.iter().map(|s| (s.id.clone(), State::Pending)).collect();
        let definition_revisions = plan.steps.iter().map(|s| (s.id.clone(), plan.revision.clone())).collect();
        Ok(Self { plan, states, next_attempt: 1, versions: BTreeMap::new(), intervention: None, dispatched_work: BTreeSet::new(), decision_modes: BTreeMap::new(), decisions: BTreeMap::new(), paused: false, cancellation_requests: BTreeMap::new(), previous_plans: Vec::new(), definition_revisions })
    }

    pub fn state(&self, id: &str) -> Option<&State> { self.states.get(id) }

    pub fn plan(&self) -> &Plan { &self.plan }

    pub fn previous_plans(&self) -> &[Plan] { &self.previous_plans }

    pub fn initial_step(&self,id:&str)->Option<&Step>{
        self.previous_plans.iter().chain(std::iter::once(&self.plan)).find_map(|p|p.steps.iter().find(|s|s.id==id))
    }

    pub fn paused(&self) -> bool { self.paused }

    /// Stop new dispatch and revoke pending creative decisions. In-flight
    /// generation/agent jobs and external edit leases are not killed.
    pub fn pause(&mut self) {
        self.paused = true;
        self.decisions.clear();
    }

    pub fn resume(&mut self) -> Result<(), String> {
        if !self.cancellation_requests.is_empty() {
            return Err("Wait for pending cancellation outcomes before resuming".into());
        }
        self.paused = false;
        Ok(())
    }

    pub fn cancellation_requested(&self, id: &str) -> Option<u32> {
        self.cancellation_requests.get(id).copied()
    }

    /// The caller must send a cancellation request to the actual executor.
    /// Keep the step Running until a terminal outcome is verified.
    pub fn request_cancel(&mut self, id: &str, attempt: u32) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        self.pause();
        self.cancellation_requests.insert(id.into(), attempt);
        Ok(())
    }

    /// Call only after the actual executor confirms the attempt has stopped.
    /// An HTTP acknowledgement or an unknown provider state is insufficient.
    pub fn confirm_cancelled(&mut self, id: &str, attempt: u32) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if self.cancellation_requested(id) != Some(attempt) {
            return Err("Pipeline cancellation was not requested".into());
        }
        self.cancellation_requests.remove(id);
        self.states.insert(id.into(), State::Cancelled);
        Ok(())
    }

    /// A definitive refusal to cancel clears the request, not the running job.
    /// Unknown outcomes remain pending for reconciliation.
    pub fn cancellation_refused(&mut self, id: &str, attempt: u32) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if self.cancellation_requested(id) != Some(attempt) {
            return Err("Pipeline cancellation was not requested".into());
        }
        self.cancellation_requests.remove(id);
        Ok(())
    }

    /// Revise one generation or agent step while paused. The caller must
    /// authenticate the editor and authorize the proposed action under normal
    /// project policy. Revision compare-and-set prevents stale UI/agent patches.
    /// This deliberately does not support graph insert/delete or changing
    /// the kind of a step. Old definitions and successful results are retained.
    /// Extend only an idle run. Existing states, result versions, decisions and
    /// definition revisions remain untouched; new steps start pending.
    pub fn append_module(&mut self,right:&Plan,link:&CompositionLink,revision:&str,label:&str)->Result<BTreeMap<String,String>,String>{
        if self.intervention.is_some()||!self.decisions.is_empty()||self.states.values().any(|s|matches!(s,State::Running{..})){
            return Err("Finish active jobs and decisions before appending a module".into())
        }
        if self.previous_plans.len()+1>=MAX_PLAN_REVISIONS||self.previous_plans.iter().any(|p|p.revision==revision){return Err("Pipeline revision limit reached".into())}
        if !matches!(self.state(&link.from),Some(State::Succeeded(_))){return Err("Choose a completed output before appending".into())}
        let (next,sources)=self.plan.compose(right,link,revision,label)?;
        for step in next.steps.iter().skip(self.plan.steps.len()){
            self.states.insert(step.id.clone(),State::Pending);
            self.definition_revisions.insert(step.id.clone(),revision.into());
        }
        self.previous_plans.push(std::mem::replace(&mut self.plan,next));
        Ok(sources)
    }

    pub fn revise_shared(&mut self,expected_revision:&str,revision:&str,shared:SharedContext)->Result<(),String>{
        if !self.paused||self.plan.revision!=expected_revision||!token(revision)||revision==expected_revision
            ||self.previous_plans.iter().any(|p|p.revision==revision)||self.previous_plans.len()+1>=MAX_PLAN_REVISIONS{return Err("Invalid shared context revision".into())}
        let mut next=self.plan.clone();next.shared=shared;next.revision=revision.into();next.validate()?;
        let mut affected=BTreeSet::new();
        for step in &self.plan.steps{
            if let Action::Generate{inputs,..}=&step.action{
                for binding in inputs.values().filter(|b|matches!(b,Binding::SharedPrompt{..}|Binding::SharedReferences{..})){
                    if serde_json::to_value(self.plan.effective_binding(binding)?).map_err(|e|e.to_string())?!=serde_json::to_value(next.effective_binding(binding)?).map_err(|e|e.to_string())?{
                        affected.extend(self.affected(&step.id));break;
                    }
                }
            }
        }
        if affected.iter().any(|id|matches!(self.state(id),Some(State::Running{..})))||self.intervention.as_ref().is_some_and(|edit|!affected.is_disjoint(&self.affected(&edit.step))){return Err("Finish affected stages before changing shared inputs".into())}
        self.previous_plans.push(std::mem::replace(&mut self.plan,next));
        for id in affected{self.definition_revisions.insert(id.clone(),revision.into());self.invalidate(id);}
        Ok(())
    }

    pub fn revise_action(&mut self, id: &str, expected_revision: &str, revision: &str, action: Action) -> Result<(), String> {
        self.revise_action_inner(id,expected_revision,revision,action,None)
    }

    /// The caller validates the replacement graph against the same live Compute.
    /// The runtime will validate it again before any dispatch.
    pub fn revise_fixed_graph(&mut self,id:&str,expected_revision:&str,revision:&str,graph:Value)->Result<(),String>{
        let Action::Generate{source,operation,revision:old_revision,..}=&self.step(id)?.action else{return Err("Not a generation stage".into())};
        let old=self.plan.graph_template(operation,old_revision).filter(|t|t.fixed_graph).ok_or("Only exact custom workflows can be replaced")?;
        let mut template=old.clone();
        let source=source.clone();
        template.operation.id=format!("fixed-{revision}");
        template.operation.revision=revision.into();
        template.operation.output_media_types=if crate::client_link::installed_graph(&graph){
            graph["outputs"].as_array().ok_or("Missing graph outputs")?.iter()
                .map(|o|o["media_type"].as_str().map(str::to_owned).ok_or("Missing output media type"))
                .collect::<Result<BTreeSet<_>,_>>()?.into_iter().collect()
        }else{vec!["image/png".into()]};
        template.graph=graph;
        template.validate()?;
        let action=Action::Generate{source,operation:template.operation.id.clone(),revision:revision.into(),inputs:BTreeMap::new()};
        self.revise_action_inner(id,expected_revision,revision,action,Some(template))
    }

    fn revise_action_inner(&mut self, id: &str, expected_revision: &str, revision: &str, action: Action,replacement:Option<GraphTemplate>) -> Result<(), String> {
        if !self.paused { return Err("Pause the pipeline before revising a step".into()); }
        if self.plan.revision != expected_revision { return Err("Stale pipeline plan revision".into()); }
        if !token(revision) || revision == expected_revision
            || self.previous_plans.iter().any(|plan| plan.revision == revision)
            || self.previous_plans.len() + 1 >= MAX_PLAN_REVISIONS {
            return Err("Invalid or exhausted pipeline revision".into());
        }
        let step = self.step(id)?;
        if !matches!((&step.action, &action),
            (Action::Generate { .. }, Action::Generate { .. }) | (Action::Agent { .. }, Action::Agent { .. }) | (Action::Terminal { .. }, Action::Terminal { .. })) {
            return Err("Only generation and agent action revisions are supported".into());
        }
        let affected = self.affected(id);
        if self.intervention.as_ref().is_some_and(|edit| !affected.is_disjoint(&self.affected(&edit.step))) {
            return Err("Finish the affected pipeline intervention before revising".into());
        }
        if affected.iter().any(|step| matches!(self.state(step), Some(State::Running { .. }))) {
            return Err("Wait for affected pipeline jobs before revising".into());
        }
        if let Action::Generate{inputs,..}=&action{
            for binding in inputs.values(){
                if let Binding::PreviousResult{version,assets}=binding{
                    let result=self.versions(id).get(*version).ok_or("Unknown previous generation version")?;
                    if assets.iter().any(|asset|!result.artifacts.iter().any(|a|&a.0==asset)){
                        return Err("Previous-result asset is not in this stage version".into());
                    }
                }
            }
        }
        let mut next = self.plan.clone();
        let revised = next.steps.iter_mut().find(|step| step.id == id).ok_or("Unknown pipeline step")?;
        revised.action = action;
        if let Some(template)=replacement{
            // Preserve definitions still used by other stages; old snapshots
            // remain in previous_plans and successful receipts.
            next.graph_templates.retain(|t|next.steps.iter().any(|s|matches!(&s.action,Action::Generate{operation,revision,..} if operation==&t.operation.id&&revision==&t.operation.revision)));
            next.graph_templates.push(template);
        }
        next.revision = revision.to_owned();
        next.validate()?;
        // Validation occurs before changing any state. Changing the action can
        // change its upstream bindings but not the identity of its descendants.
        self.previous_plans.push(std::mem::replace(&mut self.plan, next));
        self.definition_revisions.insert(id.into(), revision.into());
        for step in affected { self.invalidate(step); }
        Ok(())
    }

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

    /// A portable stage may be created as a reusable form before required
    /// owner inputs exist. It is not dispatchable until those are supplied.
    pub fn needs_inputs(&self, id: &str) -> bool {
        let Ok(step) = self.step(id) else { return false; };
        let Action::Generate { operation, revision, inputs, .. } = &step.action else { return false; };
        let Some(op) = self.plan.operation_schema(operation, revision) else { return false; };
        let template=self.plan.graph_template(operation,revision);
        op.fields.iter().any(|field| {
            let effective=match inputs.get(&field.id).map(|b|self.plan.effective_binding(b)).transpose(){Ok(v)=>v,Err(_)=>return true};
            match effective.as_ref() {
            Some(Binding::ProjectFiles { files }) => !template.and_then(|t|t.asset_bounds(&field.id)).is_some_and(|(min,max)|files.len()<=max&&(files.len()>=min||!self.plan.reference_paths(id).is_empty()&&self.plan.dynamic_reference_field(id)==Some(field.id.as_str()))),
            Some(Binding::Literal { value }) if field.required => value.is_null()
                || value.as_str().is_some_and(|s| s.trim().is_empty()),
            None => template.and_then(|t|t.asset_bounds(&field.id)).is_some_and(|(min,_)|min>0)||field.required && field.default.is_none(),
            _ => false,
        }})
    }

    fn is_ready(&self, step: &Step) -> bool {
        !self.needs_inputs(&step.id) && !self.edit_blocks(&step.id) && matches!(self.state(&step.id), Some(State::Pending))
            && step.dependencies().iter().all(|dep| matches!(self.state(dep), Some(State::Succeeded(_))))
    }

    pub fn ready(&self) -> Vec<Ready> {
        if self.paused { return Vec::new(); }
        self.plan.steps.iter().filter(|step| self.is_ready(step) && !self.decisions.contains_key(&step.id)).map(|step| match &step.action {
            Action::Generate { .. } => Ready::Generate(step.id.clone()),
            Action::Terminal { .. } => Ready::Terminal(step.id.clone()),
            Action::Agent { .. } => Ready::Agent(step.id.clone()),
            Action::Select { .. } => Ready::Select(step.id.clone()),
            Action::Review { .. } => Ready::Review(step.id.clone()),
            Action::Edit { .. } => Ready::Edit(step.id.clone()),
            Action::Export { .. } => Ready::Export(step.id.clone()),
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
        self.begin_with_references(id,source,catalog,&[])
    }
    pub fn begin_with_references(&mut self,id:&str,source:&str,catalog:&crate::generation::Catalog,dynamic:&[ProjectFileReference])->Result<Dispatch,String>{
        if self.plan.reference_paths(id).is_empty()!=dynamic.is_empty()||dynamic.len()>MAX_ARTIFACTS{return Err("Missing or unexpected dynamic reference snapshot".into())}
        if self.paused { return Err("Pipeline is paused".into()); }
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline step is not ready".into()); }
        let Action::Generate { source: expected, operation, revision, inputs } = &step.action else {
            return Err("Not a pipeline generation step".into());
        };
        if source != expected { return Err("Wrong pipeline source".into()); }
        catalog.validate()?;
        let op = catalog.operation(operation, revision).ok_or("Pipeline operation revision unavailable")?;
        let mut values = Map::new();
        for (key, binding) in inputs {
            let effective=self.plan.effective_stage_binding(id,key,binding,dynamic)?;
            let value = match &effective {
                Binding::Literal { value } => {
                    // Asset values must come from trusted staged outputs, not
                    // arbitrary strings invented inside the plan.
                    if op.fields.iter().any(|f| f.id == *key && matches!(&f.control, crate::generation::Control::Assets { .. })) {
                        return Err("Use artifact bindings for pipeline asset inputs".into());
                    }
                    value.clone()
                }
                Binding::Summary { from } => {
                    if !op.fields.iter().any(|f| f.id == *key && matches!(&f.control, crate::generation::Control::Text { .. })) {
                        return Err("Summary binding requires a text field".into());
                    }
                    // A historical version alone is insufficient. A retry or
                    // definition change has invalidated the current result.
                    if !matches!(self.state(from), Some(State::Succeeded(_))) {
                        return Err("Pipeline summary dependency is not complete".into());
                    }
                    let summary = self.versions(from).last().and_then(|v| v.summary.as_ref())
                        .ok_or("Pipeline dependency has no text summary")?;
                    Value::String(summary.clone())
                }
                Binding::ProjectFiles { files } => {
                    let Some(crate::generation::Control::Assets { media_types, .. }) =
                        op.fields.iter().find(|f| f.id == *key).map(|f| &f.control) else {
                        return Err("Project files require an asset field".into());
                    };
                    if !self.plan.graph_template(operation,revision).and_then(|t|t.asset_bounds(key)).is_some_and(|(min,max)|(min..=max).contains(&files.len()))
                        || files.iter().any(|f| !f.valid() || !crate::generation::asset_media_matches(media_types,&f.source.format.media_type)) {
                        return Err("Select the required compatible project files first".into());
                    }
                    Value::Array(files.iter().map(|f| Value::String(f.asset_id.clone())).collect())
                }
                Binding::PreviousResult { version,assets } => {
                    let result=self.versions(id).get(*version).ok_or("Unknown previous generation version")?;
                    if !self.plan.graph_template(operation,revision).and_then(|t|t.asset_bounds(key)).is_some_and(|(min,max)|(min..=max).contains(&assets.len()))
                        || assets.is_empty() || assets.iter().any(|id|!result.artifacts.iter().any(|a|&a.0==id)){
                        return Err("Invalid previous generation input".into());
                    }
                    Value::Array(assets.iter().cloned().map(Value::String).collect())
                }
                Binding::Artifacts { from } => {
                    if !op.fields.iter().any(|f| f.id == *key && matches!(&f.control, crate::generation::Control::Assets { .. })) {
                        return Err("Artifact binding requires an asset field".into());
                    }
                    let artifacts = self.artifacts(from)?;
                    if artifacts.is_empty() { return Err("Pipeline dependency has no artifact output".into()); }
                    Value::Array(artifacts.iter().map(|a| Value::String(a.0.clone())).collect())
                }
                Binding::SharedPrompt{..}|Binding::SharedReferences{..}=>return Err("Unresolved shared context".into()),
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

    pub fn begin_terminal(&mut self,id:&str)->Result<u32,String>{
        let step=self.step(id)?;
        if self.paused||!self.is_ready(step){return Err("Terminal stage is not ready".into())}
        let Action::Terminal{from,..}=&step.action else{return Err("Not a terminal stage".into())};
        for dep in from{if self.artifacts(dep)?.is_empty(){return Err("Terminal input stage has no artifacts".into())}}
        let attempt=self.next_attempt;
        self.next_attempt=attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        self.states.insert(id.into(),State::Running{attempt});
        Ok(attempt)
    }
    pub fn complete(&mut self, id: &str, attempt: u32, artifacts: Vec<Artifact>) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        match &self.step(id)?.action{
            Action::Generate{..}=>{},
            Action::Terminal{outputs,..} if outputs.len()==artifacts.len()=>{},
            Action::Terminal{..}=>return Err("Terminal result does not match declared output count".into()),
            _=>return Err("Not a pipeline generation or terminal step".into()),
        }
        if !valid_artifacts(&artifacts) { return Err("Invalid pipeline artifacts".into()); }
        self.publish(id, artifacts, ResultOrigin::Generated)
    }

    /// Reserve an agent attempt. The caller must enforce existing project
    /// routing, permissions and the requested access ceiling before dispatch.
    /// No generator endpoint, terminal permission or filesystem grant is
    /// implied by this transition.
    /// Publication changes the project, even though the immutable original
    /// stays in the artifact store. A later invalidation requires owner replay.
    pub fn begin_export(&mut self,id:&str)->Result<(u32,Artifact),String>{
        if self.paused{return Err("Pipeline is paused".into());}
        let step=self.step(id)?;
        if !self.is_ready(step){return Err("Export is not ready".into());}
        let Action::Export{from}=&step.action else{return Err("Not an Export step".into());};
        let items=self.artifacts(from)?;
        if items.len()!=1{return Err("Select exactly one artifact before export".into());}
        let artifact=items[0].clone();
        let attempt=self.next_attempt;
        self.next_attempt=attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        self.dispatched_work.insert(id.to_owned());
        self.states.insert(id.into(),State::Running{attempt});
        Ok((attempt,artifact))
    }
    pub fn complete_export(&mut self,id:&str,attempt:u32,summary:String)->Result<(),String>{
        self.check_attempt(id,attempt)?;
        let Action::Export{from}=&self.step(id)?.action else{return Err("Not an Export step".into());};
        if !bounded_text(&summary,4096){return Err("Invalid export receipt".into());}
        let items=self.artifacts(from)?.to_vec();
        if items.len()!=1{return Err("Invalid export artifact".into());}
        self.publish_result(id,items,ResultOrigin::Exported,Some(summary))
    }

    pub fn begin_agent(&mut self, id: &str) -> Result<AgentDispatch, String> {
        if self.paused { return Err("Pipeline is paused".into()); }
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline step is not ready".into()); }
        let Action::Agent { target, access, instruction, from, output } = &step.action else {
            return Err("Not a pipeline agent step".into());
        };
        let mut inputs = BTreeMap::new();
        for dependency in from {
            let artifacts = self.artifacts(dependency)?;
            if artifacts.is_empty() { return Err("Pipeline agent dependency has no artifact output".into()); }
            inputs.insert(dependency.clone(), artifacts.to_vec());
        }
        if *output == AgentOutput::PassThrough { self.pass_through(from)?; }
        let attempt = self.next_attempt;
        let dispatch = AgentDispatch { target: *target, access: *access, instruction: instruction.clone(),
            inputs, output: *output, attempt };
        self.next_attempt = attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        if dispatch.access == AgentAccess::Work { self.dispatched_work.insert(id.to_owned()); }
        self.states.insert(id.into(), State::Running { attempt });
        Ok(dispatch)
    }

    fn pass_through(&self, from: &[String]) -> Result<Vec<Artifact>, String> {
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        for dependency in from {
            for artifact in self.artifacts(dependency)? {
                if seen.insert(artifact.0.clone()) { result.push(artifact.clone()); }
            }
        }
        if !valid_artifacts(&result) { return Err("Invalid agent pass-through output".into()); }
        Ok(result)
    }

    /// The caller authenticates the completed agent attempt and validates
    /// any staged files, project writes and permission decisions. A model's
    /// ordinary text is not itself a successful completion.
    pub fn complete_agent(&mut self, id: &str, attempt: u32, summary: String, artifacts: Vec<Artifact>) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        let Action::Agent { target, from, output, .. } = &self.step(id)?.action else {
            return Err("Not a pipeline agent step".into());
        };
        if !bounded_text(&summary, 4096) { return Err("Invalid pipeline agent summary".into()); }
        let target = *target;
        let artifacts = match output {
            AgentOutput::PassThrough if artifacts.is_empty() => self.pass_through(from)?,
            AgentOutput::Completion if artifacts.is_empty() => artifacts,
            AgentOutput::Artifacts if valid_artifacts(&artifacts) => artifacts,
            _ => return Err("Unexpected pipeline agent output".into()),
        };
        self.publish_result(id, artifacts, ResultOrigin::AgentCompleted { target }, Some(summary))
    }

    /// A negative quality verdict blocks dependent work, rather than silently
    /// approving or retrying generation. Changes require a new explicit action.
    pub fn agent_requests_changes(&mut self, id: &str, attempt: u32, feedback: String) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if !matches!(&self.step(id)?.action, Action::Agent { .. }) || !bounded_text(&feedback, 8192) {
            return Err("Invalid pipeline agent feedback".into());
        }
        self.cancellation_requests.remove(id);
        self.states.insert(id.into(), State::ChangesRequested(feedback));
        Ok(())
    }

    fn publish(&mut self, id: &str, artifacts: Vec<Artifact>, origin: ResultOrigin) -> Result<(), String> {
        self.publish_result(id, artifacts, origin, None)
    }

    fn publish_result(&mut self, id: &str, artifacts: Vec<Artifact>, origin: ResultOrigin, summary: Option<String>) -> Result<(), String> {
        if self.versions.values().map(Vec::len).sum::<usize>() >= MAX_RESULT_VERSIONS {
            return Err("Pipeline result history limit reached".into());
        }
        let definition_revision = self.definition_revisions.get(id).ok_or("Unknown pipeline step revision")?.clone();
        self.versions.entry(id.into()).or_default().push(ResultVersion { artifacts: artifacts.clone(), origin, summary, definition_revision });
        self.cancellation_requests.remove(id);
        self.states.insert(id.into(), State::Succeeded(artifacts));
        Ok(())
    }

    pub fn fail(&mut self, id: &str, attempt: u32, error: String) -> Result<(), String> {
        self.check_attempt(id, attempt)?;
        if !bounded_text(&error, 4096) { return Err("Invalid pipeline error".into()); }
        self.cancellation_requests.remove(id);
        self.states.insert(id.into(), State::Failed(error));
        Ok(())
    }

    fn check_attempt(&self, id: &str, attempt: u32) -> Result<(), String> {
        if self.state(id) != Some(&State::Running { attempt }) { return Err("Stale pipeline attempt".into()); }
        Ok(())
    }

    pub fn decision_mode(&self, id: &str) -> Option<DecisionMode> {
        let step = self.step(id).ok()?;
        if !matches!(&step.action, Action::Select { .. } | Action::Review { .. }) { return None; }
        Some(self.decision_modes.get(id).copied().unwrap_or_default())
    }

    /// The plan's suggestion does not activate automation. A trusted owner
    /// action or existing owner-approved policy must set each actual mode.
    /// Changing mode revokes a pending callback, including on manual takeover.
    pub fn set_decision_mode(&mut self, id: &str, mode: DecisionMode) -> Result<(), String> {
        let current = self.decision_mode(id).ok_or("Not a pipeline decision gate")?;
        if self.state(id) != Some(&State::Pending) { return Err("Decision gate is not pending".into()); }
        if current != mode {
            self.decisions.remove(id);
            self.decision_modes.insert(id.into(), mode);
        }
        Ok(())
    }

    pub fn proposed_decision_mode(&self, id: &str) -> Option<DecisionMode> {
        self.decision_mode(id)?;
        Some(self.plan.decision_modes.get(id).copied().unwrap_or_default())
    }

    /// The caller authenticates the selected orchestrator or routed worker
    /// and binds the ticket to the run/chat/actual agent identity. Lyra mode
    /// delegates to an existing authorized worker; it is not a random choice.
    /// No manual approval of permissions can be delegated via these modes.
    pub fn begin_decision(&mut self, id: &str, actor: DecisionMode) -> Result<DecisionTicket, String> {
        if self.paused { return Err("Pipeline is paused".into()); }
        let step = self.step(id)?;
        if !self.is_ready(step) || self.decisions.contains_key(id) || self.decision_mode(id) != Some(actor) {
            return Err("Pipeline decision is not available to this actor".into());
        }
        let (from, kind) = match &step.action {
            Action::Select { from, min, max } => (from, DecisionKind::Select { min: *min, max: *max }),
            Action::Review { from } => (from, DecisionKind::Review),
            _ => return Err("Not a pipeline decision gate".into()),
        };
        let artifacts = self.artifacts(from)?.to_vec();
        if !valid_artifacts(&artifacts) { return Err("Decision requires artifact output".into()); }
        let attempt = self.next_attempt;
        self.next_attempt = attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        let ticket = DecisionTicket { step: id.into(), attempt, mode: actor, kind, artifacts };
        self.decisions.insert(id.into(), ticket.clone());
        Ok(ticket)
    }

    /// Inspect the current ticket, not a permission grant.
    pub fn decision_ticket(&self, id: &str) -> Option<&DecisionTicket> { self.decisions.get(id) }

    /// The session ended; no old decision callback may be applied.
    /// Leave execution and pause state untouched.
    pub fn revoke_decisions(&mut self) { self.decisions.clear(); }

    pub fn cancel_decision(&mut self, id: &str, attempt: u32, actor: DecisionMode) -> Result<(), String> {
        self.check_decision(id, attempt, actor)?;
        self.decisions.remove(id);
        Ok(())
    }

    fn check_decision(&self, id: &str, attempt: u32, actor: DecisionMode) -> Result<(), String> {
        if self.paused || self.decision_mode(id) != Some(actor) || !self.is_ready(self.step(id)?)
            || !self.decisions.get(id).is_some_and(|ticket| ticket.attempt == attempt && ticket.mode == actor) {
            return Err("Stale or unauthorized pipeline decision".into());
        }
        Ok(())
    }

    /// Accept only a typed decision from the currently assigned actor.
    /// A failed validation leaves the ticket available for correction.
    pub fn decide(&mut self, id: &str, attempt: u32, actor: DecisionMode, decision: Decision) -> Result<(), String> {
        self.check_decision(id, attempt, actor)?;
        self.apply_decision(id, actor, decision)?;
        self.decisions.remove(id);
        Ok(())
    }

    fn apply_decision(&mut self, id: &str, actor: DecisionMode, decision: Decision) -> Result<(), String> {
        let step = self.step(id)?;
        if !self.is_ready(step) { return Err("Pipeline decision is not ready".into()); }
        match (&step.action, decision) {
            (Action::Select { from, min, max }, Decision::Select(chosen)) => {
                if !valid_artifacts(&chosen) || !(*min..=*max).contains(&chosen.len())
                    || chosen.iter().any(|a| !self.artifacts(from).is_ok_and(|items| items.contains(a))) {
                    return Err("Invalid pipeline selection".into());
                }
                let origin = if actor == DecisionMode::Manual { ResultOrigin::Selected } else { ResultOrigin::AutoSelected(actor) };
                self.publish(id, chosen, origin)
            }
            (Action::Review { from }, Decision::Approve) => {
                let approved = self.artifacts(from)?.to_vec();
                if !valid_artifacts(&approved) { return Err("Review requires artifact output".into()); }
                let origin = if actor == DecisionMode::Manual { ResultOrigin::Approved } else { ResultOrigin::AutoApproved(actor) };
                self.publish(id, approved, origin)
            }
            (Action::Review { .. }, Decision::RequestChanges(feedback)) if bounded_text(&feedback, 8192) => {
                self.states.insert(id.into(), State::ChangesRequested(feedback));
                Ok(())
            }
            _ => Err("Invalid pipeline decision".into()),
        }
    }

    // Compatibility helpers for synchronous trusted owner actions. The chat
    // runner should use tickets for asynchronous UI and agent callbacks.
    fn manual_decision(&mut self, id: &str, decision: Decision) -> Result<(), String> {
        if self.paused || self.decision_mode(id) != Some(DecisionMode::Manual) || self.decisions.contains_key(id) {
            return Err("Manual decision is not available".into());
        }
        self.apply_decision(id, DecisionMode::Manual, decision)
    }

    pub fn select(&mut self, id: &str, chosen: Vec<Artifact>) -> Result<(), String> {
        self.manual_decision(id, Decision::Select(chosen))
    }

    pub fn approve(&mut self, id: &str) -> Result<(), String> {
        self.manual_decision(id, Decision::Approve)
    }

    pub fn request_changes(&mut self, id: &str, feedback: String) -> Result<(), String> {
        self.manual_decision(id, Decision::RequestChanges(feedback))
    }

    /// Begin a planned edit checkpoint or intervene at a completed generation/edit
    /// step. Human selection and approval gates cannot be bypassed by replacing
    /// their results. No affected job may be in flight; unrelated branches can run.
    pub fn begin_intervention(&mut self, id: &str, editor: Editor) -> Result<Intervention, String> {
        if self.intervention.is_some() { return Err("Finish the current intervention first".into()); }
        let step = self.step(id)?;
        let original = match (&step.action, self.state(id)) {
            (Action::Generate { .. } | Action::Edit { .. } | Action::Agent { output: AgentOutput::Artifacts, .. },
                Some(State::Succeeded(items))) if valid_artifacts(items) => items.clone(),
            (Action::Edit { from }, Some(State::Pending)) if self.is_ready(step) => {
                let artifacts = self.artifacts(from)?;
                if !valid_artifacts(artifacts) { return Err("Edit requires artifact output".into()); }
                artifacts.to_vec()
            }
            _ => return Err("Pipeline step cannot be edited".into()),
        };
        if self.affected(id).iter().any(|step| matches!(self.state(step), Some(State::Running { .. }))) {
            return Err("Wait for affected pipeline jobs before editing".into());
        }
        let attempt = self.next_attempt;
        self.next_attempt = attempt.checked_add(1).ok_or("Pipeline attempt limit reached")?;
        let edit = Intervention { step: id.into(), attempt, editor, original };
        for step in self.affected(id) { self.decisions.remove(&step); }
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
            if step != id { self.invalidate(step); }
        }
        self.intervention = None;
        Ok(())
    }

    /// Atomically replace one successful Generate result with owner-edited bytes.
    /// The caller verifies the exact current receipt and stores immutable artifacts.
    pub fn edit_generation(&mut self,id:&str,artifacts:Vec<Artifact>)->Result<(),String>{
        if !self.paused{return Err("Pause before importing an edited result".into());}
        if !matches!(&self.step(id)?.action,Action::Generate{..}){return Err("Only generation results can be edited".into());}
        let revision=self.versions(id).last().ok_or("Missing original result")?.definition_revision.clone();
        let edit=self.begin_intervention(id,Editor::User)?;
        if let Err(error)=self.finish_intervention(edit.attempt,artifacts){
            self.cancel_intervention(edit.attempt)?;
            return Err(error);
        }
        if let Some(last)=self.versions.get_mut(id).and_then(|v|v.last_mut()){last.definition_revision=revision;}
        Ok(())
    }

    /// Restore an immutable historical generation result, including after a
    /// failed retry or definition revision. This changes output, not the
    /// current plan. The runner must verify the original artifact receipts.
    /// No restoration of Work/Export effects or creative approvals.
    pub fn restore_generation(&mut self,id:&str,version:usize)->Result<(),String>{
        if !self.paused{return Err("Pause before restoring a result".into());}
        let step=self.step(id)?;
        if !matches!(&step.action,Action::Generate{..}|Action::Terminal{..})||self.dispatched_work.contains(id){
            return Err("Only generation results can be restored".into());
        }
        if !step.dependencies().iter().all(|dep|matches!(self.state(dep),Some(State::Succeeded(_)))){
            return Err("Restore dependencies first".into());
        }
        let affected=self.affected(id);
        if self.intervention.as_ref().is_some_and(|e|!affected.is_disjoint(&self.affected(&e.step)))
            ||affected.iter().any(|s|matches!(self.state(s),Some(State::Running{..}))){
            return Err("Wait for affected jobs or interventions before restoring".into());
        }
        let saved=self.versions(id).get(version).ok_or("Unknown generation result version")?.clone();
        if !valid_artifacts(&saved.artifacts)||!matches!(saved.origin,ResultOrigin::Generated|ResultOrigin::Restored{..}|ResultOrigin::Edited(Editor::User)){
            return Err("Version is not a restorable generation result".into());
        }
        if self.state(id)==Some(&State::Succeeded(saved.artifacts.clone())){return Err("Result is already active".into());}
        self.publish(id,saved.artifacts,ResultOrigin::Restored{version})?;
        // A restored image was produced with the historical definition, not
        // the currently edited prompt. Preserve that provenance.
        if let Some(last)=self.versions.get_mut(id).and_then(|v|v.last_mut()){last.definition_revision=saved.definition_revision;}
        self.decisions.remove(id);
        for step in affected{if step!=id{self.invalidate(step);}}
        Ok(())
    }

    /// An explicit retry invalidates only this step and transitive dependents.
    /// No in-flight attempt or active edit may be discarded. Successful result
    /// versions remain in history; the runner persists them and never deletes files.
    /// Changed prompts/parameters require a separately validated plan revision.
    pub fn retry(&mut self, id: &str) -> Result<(), String> {
        self.step(id)?;
        if !matches!(self.state(id), Some(State::Succeeded(_) | State::Failed(_) | State::ChangesRequested(_) | State::Cancelled)) {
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
        for step in affected { self.invalidate(step); }
        Ok(())
    }

    fn invalidate(&mut self, id: String) {
        self.decisions.remove(&id);
        self.cancellation_requests.remove(&id);
        let state = if self.dispatched_work.contains(&id) { State::ReplayRequired } else { State::Pending };
        self.states.insert(id, state);
    }

    /// Only a trusted, explicit owner action may authorize repeating an
    /// invalidated work step. Its previous project effects are NOT undone.
    /// Dependencies must be current; a later invalidation revokes this release.
    pub fn authorize_replay(&mut self, id: &str) -> Result<(), String> {
        let step = self.step(id)?;
        if self.state(id) != Some(&State::ReplayRequired) || self.edit_blocks(id)
            || !step.dependencies().iter().all(|dep| matches!(self.state(dep), Some(State::Succeeded(_)))) {
            return Err("Pipeline work replay is not ready".into());
        }
        self.states.insert(id.into(), State::Pending);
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
    fn shared_pipeline_prompt_is_resolved_and_revisions_invalidate_consumers(){
        let catalog=catalog();
        let op=catalog.operation("illustration.generate","1").unwrap().clone();
        let p:Plan=serde_json::from_value(json!({
            "schema_version":1,"id":"shared","revision":"v1","label":"Character",
            "shared":{"prompt":"Knight","references":[]},
            "registered_operations":[op],
            "steps":[
                {"id":"first","label":"First","action":{"kind":"generate","source":"compute","operation":"illustration.generate","revision":"1","inputs":{"prompt":{"kind":"shared_prompt"}}}},
                {"id":"second","label":"Second","after":["first"],"action":{"kind":"generate","source":"compute","operation":"illustration.generate","revision":"1","inputs":{"prompt":{"kind":"shared_prompt"}}}},
                {"id":"independent","label":"Independent","action":{"kind":"generate","source":"compute","operation":"illustration.generate","revision":"1","inputs":{"prompt":{"kind":"literal","value":"Other"}}}}
            ]
        })).unwrap();
        let mut run=Run::new(p).unwrap();
        for (id,prompt) in [("first","Knight"),("second","Knight"),("independent","Other")]{
            let d=run.begin(id,"compute",&catalog).unwrap();assert_eq!(d.inputs["prompt"],prompt);
            run.complete(id,d.attempt,items(&[id])).unwrap();
        }
        run.pause();
        run.revise_shared("v1","v2",SharedContext{prompt:"Paladin".into(),references:vec![]}).unwrap();
        assert_eq!(run.state("first"),Some(&State::Pending));assert_eq!(run.state("second"),Some(&State::Pending));
        assert!(matches!(run.state("independent"),Some(State::Succeeded(_))));
        assert_eq!(run.versions("first").len(),1);
        run.resume().unwrap();
        assert_eq!(run.begin("first","compute",&catalog).unwrap().inputs["prompt"],"Paladin");
    }
    #[test]
    fn shared_pipeline_references_are_typed_and_inherited_across_modules(){
        let mut left=composition_fixture("image/png");let mut right=composition_fixture("image/png");
        let pin:ProjectFileReference=serde_json::from_value(json!({"asset_id":"a".repeat(64),"source":{"root_id":"primary","path":"ref.png","format":{"media_type":"image/png","extension":"png"}}})).unwrap();
        left.shared.references=vec![pin.clone()];
        let Action::Generate{inputs,..}=&mut left.steps[0].action else{panic!()};
        inputs.insert("refs".into(),Binding::SharedReferences{extra:vec![pin.clone()]});
        left.validate().unwrap();
        let mut run=Run::new(left.clone()).unwrap();
        let d=run.begin("generate","compute",&left.graph_templates[0].catalog()).unwrap();
        assert_eq!(d.inputs["refs"],json!(["a".repeat(64)]));
        // A second module can use its own generated-image port and a shared
        // reference slot at another stage without a separate composition edge.
        let mut extra=right.steps[0].clone();extra.id="shared-ref".into();extra.after=vec!["review".into()];
        let Action::Generate{inputs,..}=&mut extra.action else{panic!()};
        inputs.insert("refs".into(),Binding::SharedReferences{extra:vec![]});right.steps.push(extra);
        let link=CompositionLink{from:"choose".into(),to:"generate".into(),field:"refs".into()};
        let (combined,_)=left.compose(&right,&link,"v2","Combined").unwrap();
        let Action::Generate{inputs,..}=&combined.steps.last().unwrap().action else{panic!()};
        let Binding::ProjectFiles{files}=combined.effective_binding(&inputs["refs"]).unwrap() else{panic!()};
        assert_eq!(files.len(),1);assert_eq!(files[0].asset_id,pin.asset_id);
        let mut wrong=combined.clone();wrong.shared.references[0].source.format.media_type="model/gltf-binary".into();wrong.shared.references[0].source.format.extension="glb".into();
        assert!(wrong.validate().is_err());
        assert!(!combined.composition_inputs().iter().any(|p|p.step==combined.steps.last().unwrap().id&&p.field=="refs"));
    }
    #[test]
    fn quick_generation_uses_catalog_fields_and_typed_outputs(){
        let catalog=catalog();
        let op=catalog.operation("illustration.generate","1").unwrap().clone();
        let p:Plan=serde_json::from_value(json!({
            "schema_version":1,"id":"quick","revision":"v1","label":"Character",
            "registered_operations":[op],
            "steps":[{"id":"generate","label":"Generate","action":{"kind":"generate","source":"compute","operation":"illustration.generate","revision":"1","inputs":{"prompt":{"kind":"literal","value":"Knight"}}}}]
        })).unwrap();
        p.validate().unwrap();
        assert_eq!(p.composition_outputs()[0].media_types,vec!["image/png"]);
        assert!(p.composition_inputs().iter().any(|port|port.field=="prompt"&&port.kind=="summary"));
        let mut run=Run::new(p.clone()).unwrap();
        let d=run.begin("generate","compute",&catalog).unwrap();
        assert_eq!(d.inputs["prompt"],"Knight");assert_eq!(d.inputs["width"],1024);
        run.complete("generate",d.attempt,items(&["first"])).unwrap();
        run.pause();run.retry("generate").unwrap();run.resume().unwrap();
        let d=run.begin("generate","compute",&catalog).unwrap();
        run.complete("generate",d.attempt,items(&["second"])).unwrap();
        assert_eq!(run.versions("generate").len(),2);
        let right=composition_fixture("image/png");
        let (combined,_)=p.compose(&right,&CompositionLink{from:"generate".into(),to:"generate".into(),field:"refs".into()},"v2","Combined").unwrap();
        assert_eq!(combined.steps.len(),4);
        assert_eq!(combined.registered_operations.len(),1);
    }
    #[test]
    fn fixed_quick_graph_can_be_revised_without_losing_results(){
        let graph=json!({"1":{"class_type":"SaveImage","inputs":{"filename_prefix":"before"}}});
        let p:Plan=serde_json::from_value(json!({
            "schema_version":1,"id":"quick","revision":"v1","label":"Custom",
            "graph_templates":[{"fixed_graph":true,"graph":graph,"bindings":{},
                "operation":{"id":"custom","revision":"v1","label":"Custom","fields":[],"output_media_types":["image/png"]}}],
            "steps":[{"id":"generate","label":"Generate","action":{"kind":"generate","source":"compute","operation":"custom","revision":"v1","inputs":{}}}]
        })).unwrap();
        let t=p.graph_template("custom","v1").unwrap();
        assert_eq!(t.materialize(&Map::new(),&Map::new()).unwrap(),graph);
        let mut run=Run::new(p).unwrap();
        let catalog=run.plan().graph_template("custom","v1").unwrap().catalog();
        let d=run.begin("generate","compute",&catalog).unwrap();
        run.complete("generate",d.attempt,items(&["first"])).unwrap();
        run.pause();
        let changed=json!({"1":{"class_type":"SaveImage","inputs":{"filename_prefix":"after"}}});
        run.revise_fixed_graph("generate","v1","v2",changed.clone()).unwrap();
        assert_eq!(run.versions("generate").len(),1);
        assert_eq!(run.state("generate"),Some(&State::Pending));
        assert_eq!(run.plan().graph_template("fixed-v2","v2").unwrap().materialize(&Map::new(),&Map::new()).unwrap(),changed);
        assert_eq!(run.previous_plans()[0].graph_template("custom","v1").unwrap().graph,graph);
        run.resume().unwrap();
        assert!(run.ready().contains(&Ready::Generate("generate".into())));
    }

    #[test]
    fn portable_graph_prunes_only_unused_unbound_editor_nodes(){
        let mut template:GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"portable","revision":"v1","label":"Concept","output_media_types":["image/png"],"fields":[
                {"id":"prompt","label":"Prompt","required":true,"control":{"kind":"text","max_length":256}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"Generator","inputs":{"prompt":""}},
                "2":{"class_type":"Save","inputs":{"images":["1",0]}},
                "3":{"class_type":"UnusedLoader","inputs":{"text":""}},
                "4":{"class_type":"UnusedBranch","inputs":{"input":["3",0]}}
            },"outputs":[{"node":"2","media_type":"image/png","extension":"png"}]},
            "bindings":{"prompt":[{"node":"1","input":"prompt"}]}
        })).unwrap();
        let values=json!({"prompt":"concept"});
        let graph=template.materialize(values.as_object().unwrap(),&Map::new()).unwrap();
        assert_eq!(graph["nodes"].as_object().unwrap().len(),2);
        assert!(graph["nodes"].get("3").is_none());
        assert_eq!(graph["nodes"]["1"]["inputs"]["prompt"],"concept");
        template.bindings.get_mut("prompt").unwrap().push(GraphInput{node:"3".into(),input:"text".into()});
        assert!(template.materialize(values.as_object().unwrap(),&Map::new()).unwrap_err().contains("3.text"));
        template.bindings.get_mut("prompt").unwrap().pop();
        template.graph["nodes"]["2"]["inputs"]["images"]=json!(["missing",0]);
        assert!(template.materialize(values.as_object().unwrap(),&Map::new()).is_err());
    }

    #[test]
    fn partial_reference_selection_can_be_saved_but_not_dispatched(){
        let template:GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"portable","revision":"v1","label":"Concept","output_media_types":["image/png"],"fields":[
                {"id":"refs","label":"References","required":true,"control":{"kind":"assets","media_types":["image/png"],"max_count":3}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"ListLoader","inputs":{"files":"[]"}},
                "2":{"class_type":"Save","inputs":{"images":["1",0]}}
            },"outputs":[{"node":"2","media_type":"image/png","extension":"png"}]},
            "bindings":{"refs":[{"node":"1","input":"files"}]},"asset_lists":["refs"],
            "asset_min_counts":{"refs":3}
        })).unwrap();
        let mut p=plan();p.steps.truncate(1);p.decision_modes.clear();
        let step=p.steps[0].id.clone();
        let make_pin=|ch:&str|->ProjectFileReference{serde_json::from_value(json!({
            "asset_id":ch.repeat(64),"source":{"root_id":"primary","path":format!("{ch}.png"),
                "format":{"media_type":"image/png","extension":"png"}}
        })).unwrap()};
        let mut files=vec![make_pin("a")];
        let Action::Generate{operation,revision,inputs,..}=&mut p.steps[0].action else{panic!()};
        *operation="portable".into();*revision="v1".into();
        inputs.clear();inputs.insert("refs".into(),Binding::ProjectFiles{files:files.clone()});
        p.graph_templates=vec![template.clone()];
        let mut run=Run::new(p.clone()).unwrap();
        assert!(run.needs_inputs(&step));assert!(run.ready().is_empty());
        assert!(run.begin(&step,"images",&template.catalog()).is_err());
        let mut action=p.steps[0].action.clone();
        files.push(make_pin("b"));files.push(make_pin("c"));
        if let Action::Generate{inputs,..}=&mut action{
            inputs.insert("refs".into(),Binding::ProjectFiles{files:files.clone()});
        }
        run.pause();run.revise_action(&step,&p.revision,"edited",action.clone()).unwrap();run.resume().unwrap();
        assert!(!run.needs_inputs(&step));
        let dispatch=run.begin(&step,"images",&template.catalog()).unwrap();
        assert_eq!(dispatch.inputs["refs"],json!(["a".repeat(64),"b".repeat(64),"c".repeat(64)]));
        files.push(make_pin("d"));
        if let Action::Generate{inputs,..}=&mut action{
            inputs.insert("refs".into(),Binding::ProjectFiles{files});
        }
        p.steps[0].action=action;
        assert!(p.validate().is_err());
    }

    #[test]
    fn collection_inputs_accept_variable_counts_and_normalize_only_declared_media() {
        let template:GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"collection","revision":"v1","label":"Concept","output_media_types":["image/png"],"fields":[
                {"id":"refs","label":"References","required":false,"control":{"kind":"assets","media_types":["image/*"],"max_count":64}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"ListLoader","inputs":{"files":"[]"}},
                "2":{"class_type":"Save","inputs":{"images":["1",0]}}
            },"outputs":[{"node":"2","media_type":"image/png","extension":"png"}]},
            "bindings":{"refs":[{"node":"1","input":"files"}]},"asset_lists":["refs"],
            "asset_normalize_to":{"refs":"image/png"}
        })).unwrap();
        assert_eq!(template.asset_bounds("refs"),Some((0,64)));
        let empty=template.materialize(&Map::new(),&Map::new()).unwrap();
        assert_eq!(empty["nodes"]["1"]["inputs"]["files"],json!({"lyra_asset_list":[]}));
        let a="a".repeat(64);let b="b".repeat(64);
        let assets=json!({(a.clone()):{"root_id":"primary","path":"art/A.JPG","format":{"media_type":"image/jpeg","extension":"jpg"}},
            (b.clone()):{"root_id":"primary","path":"art/B.webp","format":{"media_type":"image/webp","extension":"webp"}}});
        let values=json!({"refs":[b,a]});
        let graph=template.materialize(values.as_object().unwrap(),assets.as_object().unwrap()).unwrap();
        assert_eq!(graph["nodes"]["1"]["inputs"]["files"],json!({"lyra_asset_list":[b,a]}));
        assert_eq!(graph["normalizations"][&a],"image/png");
        let mut invalid=template.clone();invalid.asset_normalize_to.insert("refs".into(),"audio/wav".into());
        assert!(invalid.validate().is_err());
        let mut slots=template.clone();
        slots.asset_lists.clear();slots.asset_min_counts.insert("refs".into(),1);
        let crate::generation::Control::Assets{max_count,..}=&mut slots.operation.fields[0].control else{panic!()};
        *max_count=2;
        slots.graph["nodes"]["1"]["inputs"]["second"]=json!("");
        slots.bindings.get_mut("refs").unwrap().push(GraphInput{node:"1".into(),input:"second".into()});
        let one=json!({"refs":[a]});let only=json!({(a.clone()):assets[&a].clone()});
        let graph=slots.materialize(one.as_object().unwrap(),only.as_object().unwrap()).unwrap();
        assert!(graph["nodes"]["1"]["inputs"].get("second").is_none());
        slots.asset_min_counts.clear();
        assert!(slots.materialize(one.as_object().unwrap(),only.as_object().unwrap()).is_err());
    }

    #[test]
    fn interactive_graph_waits_for_owner_inputs_and_fans_out_scalar_controls() {
        let template:GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"portable","revision":"v1","label":"Concept","output_media_types":["image/png"],"fields":[
                {"id":"prompt","label":"Prompt","required":true,"control":{"kind":"text","max_length":256,"multiline":true}},
                {"id":"seed","label":"Seed","required":true,"default":42,"control":{"kind":"integer","min":0,"max":100}},
                {"id":"ref","label":"Reference","required":true,"control":{"kind":"assets","media_types":["image/png"],"max_count":1}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"Loader","inputs":{"image":"placeholder"}},
                "2":{"class_type":"Generator","inputs":{"prompt":"","seed":0,"image":["1",0]}},
                "3":{"class_type":"Generator","inputs":{"prompt":"","seed":0,"image":["1",0]}},
                "4":{"class_type":"Save","inputs":{"images":["2",0]}},
                "5":{"class_type":"Save","inputs":{"images":["3",0]}}
            },"outputs":[{"node":"4","media_type":"image/png","extension":"png"},{"node":"5","media_type":"image/png","extension":"png"}]},
            "bindings":{"ref":[{"node":"1","input":"image"}],"prompt":[{"node":"2","input":"prompt"},{"node":"3","input":"prompt"}],
                "seed":[{"node":"2","input":"seed"}]},"randomize_fields":["seed"]
        })).unwrap();
        let mut p=plan();
        p.steps.truncate(1);
        p.decision_modes.clear();
        let step=p.steps[0].id.clone();
        let Action::Generate{operation,revision,inputs,..}=&mut p.steps[0].action else{panic!()};
        *operation="portable".into();*revision="v1".into();
        *inputs=BTreeMap::from([("prompt".into(),Binding::Literal{value:json!("")}),("ref".into(),Binding::ProjectFiles{files:vec![]})]);
        p.graph_templates=vec![template.clone()];
        let mut run=Run::new(p.clone()).unwrap();
        assert!(run.needs_inputs(&step));assert!(run.ready().is_empty());
        let hash="a".repeat(64);
        let source=json!({"root_id":"primary","path":"art/reference.png","format":{"media_type":"image/png","extension":"png"}});
        let pin:ProjectFileReference=serde_json::from_value(json!({"asset_id":hash,"source":source})).unwrap();
        let mut action=p.steps[0].action.clone();
        let Action::Generate{inputs,source:alias,..}=&mut action else{panic!()};
        inputs.insert("prompt".into(),Binding::Literal{value:json!("new concept")});
        inputs.insert("ref".into(),Binding::ProjectFiles{files:vec![pin]});
        let alias=alias.clone();
        run.pause();run.revise_action(&step,&p.revision,"edited",action.clone()).unwrap();run.resume().unwrap();
        assert!(!run.needs_inputs(&step));assert_eq!(run.ready(),vec![Ready::Generate(step.clone())]);
        let dispatch=run.begin(&step,&alias,&template.catalog()).unwrap();
        assert_eq!(dispatch.inputs["seed"],42);
        let assets=json!({(hash.clone()):source});
        let graph=template.materialize(&dispatch.inputs,assets.as_object().unwrap()).unwrap();
        assert_eq!(graph["nodes"]["2"]["inputs"]["prompt"],"new concept");
        assert_eq!(graph["nodes"]["3"]["inputs"]["prompt"],"new concept");
        assert_eq!(graph["nodes"]["1"]["inputs"]["image"],json!({"lyra_asset":hash}));
        assert_eq!(graph["assets"],assets);
        let mut invalid_template=template.clone();invalid_template.randomize_fields=vec!["prompt".into()];
        assert!(invalid_template.validate().is_err());
        let Action::Generate{inputs,..}=&mut action else{panic!()};
        let Some(Binding::ProjectFiles{files})=inputs.get_mut("ref") else{panic!()};
        files[0].source.path="../private.png".into();
        p.steps[0].action=action;
        assert!(p.validate().is_err());
    }

    #[test]
    fn portable_graph_materializes_ordered_asset_inputs_without_fixed_receipts() {
        let template: GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"mesh","revision":"v1","label":"Mesh","output_media_types":["model/gltf-binary"],"fields":[
                {"id":"views","label":"Views","required":true,"control":{"kind":"assets","media_types":["image/png"],"max_count":2}},
                {"id":"prompt","label":"Prompt","required":true,"control":{"kind":"text","max_length":256}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"Loader","inputs":{"image":"placeholder"}},
                "2":{"class_type":"Loader","inputs":{"image":"placeholder"}},
                "3":{"class_type":"Mesh","inputs":{"a":["1",0],"b":["2",0],"prompt":""}},
                "4":{"class_type":"Save","inputs":{"mesh":["3",0]},"_meta":{"title":"ignored"}}
            },"outputs":[{"node":"4","media_type":"model/gltf-binary","extension":"glb"}]},
            "bindings":{"views":[{"node":"1","input":"image"},{"node":"2","input":"image"}],"prompt":[{"node":"3","input":"prompt"}]}
        })).unwrap();
        let a="a".repeat(64);let b="b".repeat(64);
        let source=json!({"chat_id":"c".repeat(32),"job_id":"d".repeat(32),"format":{"media_type":"image/png","extension":"png"}});
        let assets=json!({(a.clone()):source,(b.clone()):source});
        let values=json!({"views":[b,a],"prompt":"new prompt"});
        let graph=template.materialize(values.as_object().unwrap(),assets.as_object().unwrap()).unwrap();
        assert_eq!(graph["nodes"]["1"]["inputs"]["image"],json!({"lyra_asset":b}));
        assert_eq!(graph["nodes"]["2"]["inputs"]["image"],json!({"lyra_asset":a}));
        assert_eq!(graph["nodes"]["3"]["inputs"]["prompt"],"new prompt");
        assert!(graph["nodes"]["4"].get("_meta").is_none());
        assert_eq!(graph["assets"],assets);
        assert!(template.materialize(values.as_object().unwrap(),&Map::new()).is_err());
        let wrong=json!({"views":[a],"prompt":"new prompt"});
        assert!(template.materialize(wrong.as_object().unwrap(),assets.as_object().unwrap()).is_err());
        let mut bad=template.clone();let duplicate=bad.bindings["views"][0].clone();bad.bindings.get_mut("views").unwrap()[1]=duplicate;
        assert!(bad.validate().is_err());
        let mut bad=template.clone();bad.graph["assets"]=assets;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn terminal_stage_waits_for_artifacts_and_preserves_history_on_retry(){
        let mut p=composition_fixture("image/png");
        p.steps.truncate(2);
        p.steps.push(Step{id:"render".into(),label:"Render".into(),after:vec![],action:Action::Terminal{
            command:"python -c 'print(1)'".into(),from:vec!["choose".into()],
            outputs:vec![TerminalOutput{name:"front.png".into(),media_type:"image/png".into()}],timeout_secs:300}});
        p.steps.push(Step{id:"verify".into(),label:"Verify".into(),after:vec![],action:Action::Review{from:"render".into()}});
        p.validate().unwrap();
        let mut run=Run::new(p.clone()).unwrap();
        assert!(run.begin_terminal("render").is_err());
        let d=run.begin("generate","compute",&p.graph_templates[0].catalog()).unwrap();
        let a="a".repeat(64);let b="b".repeat(64);
        run.complete("generate",d.attempt,items(&[&a])).unwrap();
        run.select("choose",items(&[&a])).unwrap();
        assert!(run.ready().contains(&Ready::Terminal("render".into())));
        let attempt=run.begin_terminal("render").unwrap();
        assert!(run.complete("render",attempt,items(&[&a,&b])).is_err());
        run.complete("render",attempt,items(&[&b])).unwrap();
        run.approve("verify").unwrap();
        assert_eq!(run.versions("render")[0].artifacts,items(&[&b]));
        run.retry("render").unwrap();
        assert!(matches!(run.state("choose"),Some(State::Succeeded(_))));
        assert_eq!(run.state("verify"),Some(&State::Pending));
        assert_eq!(run.versions("render").len(),1);
        let output=p.composition_outputs().into_iter().find(|p|p.step=="render").unwrap();
        assert_eq!(output.media_types,vec!["image/png"]);assert_eq!(output.min,Some(1));
        for name in ["../front.png","/front.png","a/b.png","CON.png","a.exe","a.png:stream","a..png"]{
            let output=TerminalOutput{name:name.into(),media_type:"image/png".into()};
            assert!(!terminal_definition_valid("echo test",&[],&[output],300),"{name}");
        }
        let outputs=vec![TerminalOutput{name:"front.png".into(),media_type:"image/png".into()},TerminalOutput{name:"FRONT.png".into(),media_type:"image/png".into()}];
        assert!(!terminal_definition_valid("echo test",&[],&outputs,300));
    }

    fn composition_fixture(media:&str)->Plan{
        serde_json::from_value(json!({
            "schema_version":1,"id":"portable","revision":"v1","label":"Original",
            "steps":[
                {"id":"generate","label":"Generate","action":{"kind":"generate","source":"compute","operation":"portable","revision":"v1","inputs":{"refs":{"kind":"project_files","files":[]}}}},
                {"id":"choose","label":"Choose","action":{"kind":"select","from":"generate","min":1,"max":1}},
                {"id":"review","label":"Review","action":{"kind":"review","from":"choose"}}
            ],
            "graph_templates":[{
                "operation":{"id":"portable","revision":"v1","label":"Generate","fields":[
                    {"id":"refs","label":"References","required":false,"control":{"kind":"assets","media_types":[media],"max_count":1}}
                ],"output_media_types":[media]},
                "graph":{"policy":"installed_nodes_v1","nodes":{"1":{"class_type":"Generator","inputs":{"refs":"[]"}},
                    "2":{"class_type":"Save","inputs":{"output":["1",0]}}},
                    "outputs":[{"node":"2","extension":if media=="image/png"{"png"}else{"glb"},"media_type":media}]},
                "bindings":{"refs":[{"node":"1","input":"refs"}]},"asset_lists":["refs"]
            }],
            "decision_modes":{"choose":"orchestrator"}
        })).unwrap()
    }
    #[test]
    fn pipeline_live_references_merge_and_validate_per_attempt(){
        let mut p=composition_fixture("image/png");
        let Action::Generate{inputs,..}=&mut p.steps[0].action else{panic!()};
        inputs.insert("refs".into(),Binding::SharedReferences{extra:vec![]});
        p.reference_paths.insert("generate".into(),vec!["style".into()]);
        let pin:ProjectFileReference=serde_json::from_value(json!({"asset_id":"a".repeat(64),"source":{"root_id":"primary","path":"style/ref.png","format":{"media_type":"image/png","extension":"png"}}})).unwrap();
        p.validate().unwrap();
        let catalog=p.graph_templates[0].catalog();
        let mut run=Run::new(p.clone()).unwrap();
        assert!(run.begin("generate","compute",&catalog).is_err());
        assert_eq!(run.begin_with_references("generate","compute",&catalog,&[pin.clone()]).unwrap().inputs["refs"],json!(["a".repeat(64)]));
        let mut outside=pin.clone();outside.source.path="other/ref.png".into();
        assert!(Run::new(p.clone()).unwrap().begin_with_references("generate","compute",&catalog,&[outside]).is_err());
        p.shared.references=vec![pin.clone()];
        let mut other=pin.clone();other.asset_id="b".repeat(64);
        assert!(Run::new(p.clone()).unwrap().begin_with_references("generate","compute",&catalog,&[other]).is_err());
        assert!(Run::new(p.clone()).unwrap().begin_with_references("generate","compute",&catalog,&[pin]).is_ok());
        p.shared.references.clear();
        let left=composition_fixture("image/png");
        let mut right=left.clone();
        let mut extra=p.steps[0].clone();extra.id="style".into();extra.after=vec!["review".into()];
        right.steps.push(extra);right.reference_paths.insert("style".into(),vec!["style".into()]);
        let (combined,_)=left.compose(&right,&CompositionLink{from:"choose".into(),to:"generate".into(),field:"refs".into()},"v2","Combined").unwrap();
        assert_eq!(combined.reference_paths(combined.steps.last().unwrap().id.as_str()),&["style".to_string()]);
    }

    #[test]
    fn pipeline_documentation_paths_survive_composition_without_new_permissions(){
        let left=composition_fixture("image/png");let mut right=composition_fixture("image/png");
        right.steps.push(Step{id:"inspect".into(),label:"Inspect".into(),after:vec!["review".into()],action:Action::Agent{
            target:AgentTarget::Worker,access:AgentAccess::Inspect,instruction:"Check style".into(),from:vec!["choose".into()],output:AgentOutput::Completion}});
        right.documentation.insert("inspect".into(),vec!["art_generation/rules.md".into()]);
        right.validate().unwrap();
        let link=CompositionLink{from:"choose".into(),to:"generate".into(),field:"refs".into()};
        let (combined,_)=left.compose(&right,&link,"v2","Combined").unwrap();
        let stage=&combined.steps.last().unwrap().id;
        assert_ne!(stage,"inspect");
        assert_eq!(combined.documentation_paths(stage),&["art_generation/rules.md".to_string()]);
        assert!(combined.documentation_paths("choose").is_empty());
        let mut bad=right.clone();bad.documentation.insert("inspect".into(),vec!["../secret.md".into()]);
        assert!(bad.validate().is_err());
        bad=right.clone();bad.documentation.insert("choose".into(),vec!["rules.md".into()]);
        assert!(bad.validate().is_err());
        for path in ["../secret.md","/etc/test.md","C:/secret.md","dir/.git/config.md","dir//rules.md"]{assert!(!valid_documentation_path(path));}
        assert!(valid_documentation_path("agent_docs/art_generation"));
    }

    #[test]
    fn composition_preserves_gates_namespaces_and_independent_retry(){
        let left=composition_fixture("image/png");let right=composition_fixture("image/png");
        let link=CompositionLink{from:"choose".into(),to:"generate".into(),field:"refs".into()};
        let (combined,aliases)=left.compose(&right,&link,"v2","Combined").unwrap();
        assert_eq!(combined.steps.len(),6);
        assert_eq!(combined.modules.len(),2);
        assert_eq!(left.steps.len(),3);
        assert_eq!(right.graph_templates[0].operation.id,"portable");
        let new_step=&combined.steps[3];let new_id=new_step.id.clone();
        let Action::Generate{source,operation,revision,inputs}=&new_step.action else{panic!()};
        assert_eq!(source,&aliases["compute"]);assert_ne!(operation,"portable");
        assert!(matches!(&inputs["refs"],Binding::Artifacts{from} if from=="choose"));
        assert!(new_step.after.contains(&"review".to_owned()));
        let catalog=combined.graph_template(operation,revision).unwrap().catalog();
        let mut run=Run::new(combined.clone()).unwrap();
        let d=run.begin("generate","compute",&left.graph_templates[0].catalog()).unwrap();
        let a="a".repeat(64);let b="b".repeat(64);
        run.complete("generate",d.attempt,items(&[&a])).unwrap();
        run.select("choose",items(&[&a])).unwrap();
        assert!(run.begin(&new_id,source,&catalog).is_err());
        run.approve("review").unwrap();
        let d=run.begin(&new_id,source,&catalog).unwrap();assert_eq!(d.inputs["refs"],json!([a]));
        run.complete(&new_id,d.attempt,items(&[&b])).unwrap();
        run.retry(&new_id).unwrap();assert!(matches!(run.state("generate"),Some(State::Succeeded(_))));
        run.retry("generate").unwrap();assert_eq!(run.state(&new_id),Some(&State::Pending));
        let (third,_)=combined.compose(&right,&CompositionLink{from:combined.steps[5].id.clone(),..link.clone()},"v3","Three modules").unwrap();
        assert_eq!(third.modules.len(),3);
        assert!(left.compose(&composition_fixture("model/gltf-binary"),&link,"v2","Wrong").is_err());
        let mut wrong_count=right.clone();
        if let crate::generation::Control::Assets{max_count,..}=&mut wrong_count.graph_templates[0].operation.fields[0].control{*max_count=2;}
        wrong_count.graph_templates[0].operation.fields[0].required=true;
        wrong_count.graph_templates[0].asset_min_counts.insert("refs".into(),2);
        assert!(left.compose(&wrong_count,&link,"v2","Wrong count").is_err());
    }
    #[test]
    fn live_composition_retains_original_versions_and_waits_for_current_result(){
        let left=composition_fixture("image/png");let right=left.clone();
        let link=CompositionLink{from:"review".into(),to:"generate".into(),field:"refs".into()};
        let mut run=Run::new(left.clone()).unwrap();
        assert!(run.append_module(&right,&link,"v2","Combined").is_err());
        let d=run.begin("generate","compute",&left.graph_templates[0].catalog()).unwrap();
        let a="a".repeat(64);
        run.complete("generate",d.attempt,items(&[&a])).unwrap();
        run.select("choose",items(&[&a])).unwrap();
        run.approve("review").unwrap();
        run.append_module(&right,&link,"v2","Combined").unwrap();
        let new=run.plan().steps[3].id.clone();
        assert_eq!(run.versions("generate").len(),1);
        assert_eq!(run.versions("generate")[0].artifacts,items(&[&a]));
        assert_eq!(run.state(&new),Some(&State::Pending));
        assert!(run.ready().contains(&Ready::Generate(new.clone())));
        assert!(run.initial_step(&new).is_some());
        run.retry("generate").unwrap();
        assert!(!run.ready().contains(&Ready::Generate(new)));
    }

    #[test]
    fn previous_result_binding_is_version_pinned_and_requires_actual_same_stage_history(){
        let template:GraphTemplate=serde_json::from_value(json!({
            "operation":{"id":"portable","revision":"v1","label":"Concept","output_media_types":["image/png"],"fields":[
                {"id":"prompt","label":"Prompt","required":true,"control":{"kind":"text","max_length":256}},
                {"id":"ref","label":"Reference","required":false,"control":{"kind":"assets","media_types":["image/png"],"max_count":1}}
            ]},
            "graph":{"policy":"installed_nodes_v1","nodes":{
                "1":{"class_type":"Generator","inputs":{"prompt":"","reference":""}},
                "2":{"class_type":"Save","inputs":{"images":["1",0]}}
            },"outputs":[{"node":"2","media_type":"image/png","extension":"png"}]},
            "bindings":{"prompt":[{"node":"1","input":"prompt"}],"ref":[{"node":"1","input":"reference"}]},
            "asset_min_counts":{"ref":0}
        })).unwrap();
        let mut p=plan();p.steps.truncate(1);p.decision_modes.clear();
        let id=p.steps[0].id.clone();
        let Action::Generate{operation,revision,inputs,..}=&mut p.steps[0].action else{panic!()};
        *operation="portable".into();*revision="v1".into();
        inputs.clear();inputs.insert("prompt".into(),Binding::Literal{value:json!("first")});
        p.graph_templates=vec![template.clone()];
        let a="a".repeat(64);let b="b".repeat(64);
        let mut revised=p.steps[0].action.clone();
        if let Action::Generate{inputs,..}=&mut revised{
            inputs.insert("ref".into(),Binding::PreviousResult{version:0,assets:vec![a.clone()]});
        }
        let mut bad=p.clone();bad.steps[0].action=revised.clone();
        assert!(Run::new(bad).is_err());
        let mut run=Run::new(p.clone()).unwrap();
        run.pause();assert!(run.revise_action(&id,&p.revision,"v2",revised.clone()).is_err());run.resume().unwrap();
        let d=run.begin(&id,"images",&template.catalog()).unwrap();
        run.complete(&id,d.attempt,items(&[&a])).unwrap();
        run.pause();
        let mut wrong=revised.clone();
        if let Action::Generate{inputs,..}=&mut wrong{inputs.insert("ref".into(),Binding::PreviousResult{version:0,assets:vec![b.clone()]});}
        assert!(run.revise_action(&id,&p.revision,"v2",wrong).is_err());
        run.revise_action(&id,&p.revision,"v2",revised).unwrap();
        run.resume().unwrap();
        let d=run.begin(&id,"images",&template.catalog()).unwrap();
        assert_eq!(d.inputs["ref"],json!([a.clone()]));
        run.complete(&id,d.attempt,items(&[&b])).unwrap();
        run.pause();run.retry(&id).unwrap();run.resume().unwrap();
        let d=run.begin(&id,"images",&template.catalog()).unwrap();
        assert_eq!(d.inputs["ref"],json!([a]));
        assert_eq!(run.versions(&id).len(),2);
    }

    #[test]
    fn generation_restore_keeps_definition_history_and_invalidates_only_descendants(){
        let mut p=plan();p.steps.truncate(1);p.decision_modes.clear();
        let source=p.steps[0].id.clone();
        let mut independent=p.steps[0].clone();independent.id="other".into();
        p.steps.push(independent);
        p.steps.push(Step{id:"save".into(),label:"Save".into(),after:vec![],action:Action::Export{from:source.clone()}});
        let cat=catalog();let mut run=Run::new(p).unwrap();
        let d=run.begin(&source,"images",&cat).unwrap();
        run.complete(&source,d.attempt,items(&["first"])).unwrap();
        let d=run.begin("other","images",&cat).unwrap();
        run.complete("other",d.attempt,items(&["independent"])).unwrap();
        let (attempt,_)=run.begin_export("save").unwrap();
        run.complete_export("save",attempt,"saved.png".into()).unwrap();
        assert!(run.restore_generation(&source,0).is_err());
        run.pause();
        let mut changed=run.plan().steps[0].action.clone();
        if let Action::Generate{inputs,..}=&mut changed{inputs.insert("prompt".into(),Binding::Literal{value:json!("New prompt")});}
        run.revise_action(&source,"1","2",changed).unwrap();
        assert_eq!(run.state("save"),Some(&State::ReplayRequired));
        run.resume().unwrap();
        let d=run.begin(&source,"images",&cat).unwrap();
        assert_eq!(d.inputs["prompt"],"New prompt");
        run.fail(&source,d.attempt,"Failed".into()).unwrap();
        run.pause();
        assert!(run.restore_generation(&source,99).is_err());
        run.restore_generation(&source,0).unwrap();
        assert_eq!(run.state(&source),Some(&State::Succeeded(items(&["first"]))));
        assert_eq!(run.state("other"),Some(&State::Succeeded(items(&["independent"]))));
        assert_eq!(run.state("save"),Some(&State::ReplayRequired));
        assert_eq!(run.plan().revision,"2");
        assert_eq!(run.versions(&source)[1].definition_revision,"1");
        assert_eq!(run.versions(&source)[1].origin,ResultOrigin::Restored{version:0});
        assert!(run.restore_generation(&source,0).is_err());
        assert!(run.restore_generation("save",0).is_err());
        run.retry(&source).unwrap();run.resume().unwrap();
        let d=run.begin(&source,"images",&cat).unwrap();
        assert_eq!(d.inputs["prompt"],"New prompt");
        run.pause();
        assert!(run.restore_generation(&source,0).is_err());
    }

    #[test]
    fn export_requires_single_current_artifact_and_explicit_replay(){
        let mut p=plan();
        p.steps.truncate(1);
        p.decision_modes.clear();
        p.steps.push(Step{id:"export".into(),label:"Export".into(),after:vec![],action:Action::Export{from:p.steps[0].id.clone()}});
        let source=p.steps[0].id.clone();
        let Action::Generate{source:node,..}=&p.steps[0].action else{panic!("expected generate")};
        let node=node.clone();
        let cat=catalog();
        let mut run=Run::new(p.clone()).unwrap();
        assert!(run.begin_export("export").is_err());
        let d=run.begin(&source,&node,&cat).unwrap();
        run.complete(&source,d.attempt,items(&["first","second"])).unwrap();
        assert!(run.begin_export("export").is_err());
        run.retry(&source).unwrap();
        let d=run.begin(&source,&node,&cat).unwrap();
        run.complete(&source,d.attempt,items(&["first"])).unwrap();
        let (attempt,artifact)=run.begin_export("export").unwrap();
        assert_eq!(artifact,Artifact("first".into()));
        run.complete_export("export",attempt,"assets/first.png".into()).unwrap();
        assert_eq!(run.state("export"),Some(&State::Succeeded(items(&["first"]))));
        assert_eq!(run.versions("export")[0].origin,ResultOrigin::Exported);
        run.retry(&source).unwrap();
        assert_eq!(run.state("export"),Some(&State::ReplayRequired));
        assert!(run.authorize_replay("export").is_err());
        let d=run.begin(&source,&node,&cat).unwrap();
        run.complete(&source,d.attempt,items(&["second"])).unwrap();
        assert!(run.begin_export("export").is_err());
        run.authorize_replay("export").unwrap();
        let (next,artifact)=run.begin_export("export").unwrap();
        assert_ne!(attempt,next);assert_eq!(artifact,Artifact("second".into()));
        assert!(run.complete_export("export",attempt,"stale".into()).is_err());
        assert_eq!(run.versions("export")[0].artifacts,items(&["first"]));
    }

    #[test]
    fn summary_binding_waits_for_current_agent_result_and_invalidates_only_dependents() {
        let mut p = plan();
        p.steps = vec![
            Step { id: "draft".into(), label: "Draft prompt".into(), after: vec![], action: Action::Agent {
                target: AgentTarget::Worker, access: AgentAccess::Inspect, instruction: "Create a prompt".into(),
                from: vec![], output: AgentOutput::Completion } },
            Step { id: "render".into(), label: "Render".into(), after: vec![], action: Action::Generate {
                source: "images".into(), operation: "illustration.generate".into(), revision: "1".into(),
                inputs: BTreeMap::from([("prompt".into(), Binding::Summary { from: "draft".into() })]) } },
            Step { id: "independent".into(), label: "Independent".into(), after: vec![], action: Action::Generate {
                source: "images".into(), operation: "illustration.generate".into(), revision: "1".into(),
                inputs: BTreeMap::from([("prompt".into(), Binding::Literal { value: json!("Other scene") })]) } },
        ];
        p.decision_modes.clear();
        let mut run = Run::new(p.clone()).unwrap();
        let cat = catalog();
        assert!(run.begin("render", "images", &cat).is_err());
        let d = run.begin_agent("draft").unwrap();
        run.complete_agent("draft", d.attempt, "A forest guardian".into(), vec![]).unwrap();
        let first = run.begin("render", "images", &cat).unwrap();
        assert_eq!(first.inputs["prompt"], "A forest guardian");
        run.complete("render", first.attempt, items(&["first"])).unwrap();
        let independent = run.begin("independent", "images", &cat).unwrap();
        run.complete("independent", independent.attempt, items(&["other"])).unwrap();
        run.retry("draft").unwrap();
        assert_eq!(run.state("render"), Some(&State::Pending));
        assert_eq!(run.state("independent"), Some(&State::Succeeded(items(&["other"]))));
        assert!(run.begin("render", "images", &cat).is_err());
        assert_eq!(run.versions("draft")[0].summary.as_deref(), Some("A forest guardian"));
        let d = run.begin_agent("draft").unwrap();
        run.complete_agent("draft", d.attempt, "A desert guardian".into(), vec![]).unwrap();
        let second = run.begin("render", "images", &cat).unwrap();
        assert_eq!(second.inputs["prompt"], "A desert guardian");
        assert_eq!(first.inputs["prompt"], "A forest guardian");
        assert_eq!(run.versions("render")[0].artifacts, items(&["first"]));

        // Text summaries are validated by the destination control as-is.
        let mut strict_catalog = cat.clone();
        let field = strict_catalog.tabs[0].operations[0].fields.iter_mut().find(|f| f.id == "prompt").unwrap();
        field.control = crate::generation::Control::Text { max_length: 8, multiline: false };
        let mut too_long = Run::new(p.clone()).unwrap();
        let d = too_long.begin_agent("draft").unwrap();
        too_long.complete_agent("draft", d.attempt, "A forest guardian".into(), vec![]).unwrap();
        assert!(too_long.begin("render", "images", &strict_catalog).is_err());
        assert_eq!(too_long.state("render"), Some(&State::Pending));
        let mut multiline = Run::new(p.clone()).unwrap();
        let d = multiline.begin_agent("draft").unwrap();
        multiline.complete_agent("draft", d.attempt, "one\ntwo".into(), vec![]).unwrap();
        assert!(multiline.begin("render", "images", &strict_catalog).is_err());

        // Non-agent sources and forward references are rejected at plan
        // validation; the catalog rejects non-text destinations at dispatch.
        let mut bad = p.clone();
        if let Action::Generate { inputs, .. } = &mut bad.steps[1].action {
            inputs.insert("prompt".into(), Binding::Summary { from: "independent".into() });
        }
        assert!(bad.validate().is_err());
        if let Action::Generate { inputs, .. } = &mut p.steps[1].action {
            inputs.insert("width".into(), Binding::Summary { from: "draft".into() });
        }
        let mut run = Run::new(p).unwrap();
        let d = run.begin_agent("draft").unwrap();
        run.complete_agent("draft", d.attempt, "1024".into(), vec![]).unwrap();
        assert!(run.begin("render", "images", &cat).is_err());
        assert_eq!(run.state("render"), Some(&State::Pending));
    }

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
    fn inspect_agent_gates_generation_and_work_agent_replay_requires_owner_release() {
        let mut p = plan();
        p.steps.insert(4, Step {
            id: "inspect".into(), label: "Inspect views".into(), after: vec![],
            action: Action::Agent { target: AgentTarget::Worker, access: AgentAccess::Inspect,
                instruction: "Check consistency".into(), from: vec!["review".into()], output: AgentOutput::PassThrough },
        });
        if let Action::Generate { inputs, .. } = &mut p.steps[5].action {
            inputs.insert("reference".into(), Binding::Artifacts { from: "inspect".into() });
        } else { panic!("expected mesh operation"); }
        p.steps.push(Step {
            id: "integrate".into(), label: "Integrate into game".into(), after: vec![],
            action: Action::Agent { target: AgentTarget::Orchestrator, access: AgentAccess::Work,
                instruction: "Import model into Godot".into(), from: vec!["mesh".into()], output: AgentOutput::Completion },
        });
        let mut run = Run::new(p).unwrap();
        let catalog = catalog();
        let first = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", first.attempt, items(&["a"])).unwrap();
        run.select("choose", items(&["a"])).unwrap();
        let views = run.begin("views", "images", &catalog).unwrap();
        run.complete("views", views.attempt, items(&["front"])).unwrap();
        run.approve("review").unwrap();
        assert_eq!(run.ready(), vec![Ready::Agent("inspect".into())]);
        assert!(run.begin("inspect", "images", &catalog).is_err());
        let check = run.begin_agent("inspect").unwrap();
        assert_eq!(check.access, AgentAccess::Inspect);
        assert_eq!(check.inputs["review"], items(&["front"]));
        assert!(run.complete("inspect", check.attempt, items(&["fake"])).is_err());
        assert!(run.complete_agent("inspect", check.attempt, "OK".into(), items(&["fake"])).is_err());
        run.agent_requests_changes("inspect", check.attempt, "Fix the view".into()).unwrap();
        assert!(run.ready().is_empty());
        run.retry("inspect").unwrap();
        let next = run.begin_agent("inspect").unwrap();
        assert!(run.complete_agent("inspect", check.attempt, "Stale".into(), vec![]).is_err());
        run.complete_agent("inspect", next.attempt, "Consistent".into(), vec![]).unwrap();
        assert_eq!(run.versions("inspect")[0].summary.as_deref(), Some("Consistent"));
        let mesh = run.begin("mesh", "geometry", &catalog).unwrap();
        assert_eq!(mesh.inputs["reference"], json!(["front"]));
        run.complete("mesh", mesh.attempt, items(&["mesh-v1"])).unwrap();
        let integrate = run.begin_agent("integrate").unwrap();
        assert_eq!(integrate.target, AgentTarget::Orchestrator);
        assert_eq!(integrate.inputs["mesh"], items(&["mesh-v1"]));
        run.complete_agent("integrate", integrate.attempt, "Imported".into(), vec![]).unwrap();
        let edit = run.begin_intervention("mesh", Editor::User).unwrap();
        run.finish_intervention(edit.attempt, items(&["mesh-v2"])).unwrap();
        assert_eq!(run.state("integrate"), Some(&State::ReplayRequired));
        assert!(run.ready().is_empty());
        assert!(run.begin_agent("integrate").is_err());
        assert_eq!(run.versions("integrate")[0].summary.as_deref(), Some("Imported"));
        run.authorize_replay("integrate").unwrap();
        let integrate = run.begin_agent("integrate").unwrap();
        assert_eq!(integrate.inputs["mesh"], items(&["mesh-v2"]));
        run.fail("integrate", integrate.attempt, "Uncertain import".into()).unwrap();
        run.retry("integrate").unwrap();
        assert_eq!(run.state("integrate"), Some(&State::ReplayRequired));
    }

    #[test]
    fn inspect_scope_cannot_declare_artifact_writes_and_completion_is_order_only() {
        let mut p = plan();
        p.steps.push(Step {
            id: "agent".into(), label: "Check".into(), after: vec![],
            action: Action::Agent { target: AgentTarget::Worker, access: AgentAccess::Inspect,
                instruction: "Check".into(), from: vec![], output: AgentOutput::Artifacts },
        });
        assert!(p.validate().is_err());
        p.steps = vec![Step { id: "check".into(), label: "Check".into(), after: vec![],
            action: Action::Agent { target: AgentTarget::Worker, access: AgentAccess::Inspect,
                instruction: "Check".into(), from: vec![], output: AgentOutput::Completion } },
            Step { id: "review".into(), label: "Review".into(), after: vec![],
                action: Action::Review { from: "check".into() } }];
        let mut run = Run::new(p).unwrap();
        let job = run.begin_agent("check").unwrap();
        run.complete_agent("check", job.attempt, "OK".into(), vec![]).unwrap();
        assert!(run.approve("review").is_err());
    }

    #[test]
    fn delegated_decisions_can_be_taken_over_and_old_callbacks_are_rejected() {
        let mut p = plan();
        p.decision_modes.insert("choose".into(), DecisionMode::Orchestrator);
        let mut run = Run::new(p).unwrap();
        assert_eq!(run.proposed_decision_mode("choose"), Some(DecisionMode::Orchestrator));
        assert_eq!(run.decision_mode("choose"), Some(DecisionMode::Manual));
        run.set_decision_mode("choose", DecisionMode::Orchestrator).unwrap();
        let catalog = catalog();
        let job = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", job.attempt, items(&["a","b"])).unwrap();
        assert!(run.select("choose", items(&["a"])).is_err());
        assert!(run.begin_decision("choose", DecisionMode::Lyra).is_err());
        let ticket = run.begin_decision("choose", DecisionMode::Orchestrator).unwrap();
        assert_eq!(ticket.artifacts, items(&["a","b"]));
        assert!(run.ready().is_empty());
        assert!(run.decide("choose", ticket.attempt, DecisionMode::Orchestrator, Decision::Select(items(&["outside"]))).is_err());
        run.set_decision_mode("choose", DecisionMode::Manual).unwrap();
        let manual = run.begin_decision("choose", DecisionMode::Manual).unwrap();
        assert!(run.decide("choose", ticket.attempt, DecisionMode::Orchestrator, Decision::Select(items(&["a"]))).is_err());
        run.decide("choose", manual.attempt, DecisionMode::Manual, Decision::Select(items(&["b"]))).unwrap();
        let views = run.begin("views", "images", &catalog).unwrap();
        run.complete("views", views.attempt, items(&["front"])).unwrap();
        run.set_decision_mode("review", DecisionMode::Lyra).unwrap();
        let old = run.begin_decision("review", DecisionMode::Lyra).unwrap();
        let edit = run.begin_intervention("views", Editor::User).unwrap();
        run.cancel_intervention(edit.attempt).unwrap();
        assert!(run.decide("review", old.attempt, DecisionMode::Lyra, Decision::Approve).is_err());
        let next = run.begin_decision("review", DecisionMode::Lyra).unwrap();
        run.decide("review", next.attempt, DecisionMode::Lyra, Decision::Approve).unwrap();
        assert_eq!(run.versions("review")[0].origin, ResultOrigin::AutoApproved(DecisionMode::Lyra));
        assert!(run.begin("mesh", "geometry", &catalog).is_ok());
    }

    #[test]
    fn automatic_choice_is_versioned_and_retry_revokes_pending_decisions() {
        let mut run = Run::new(plan()).unwrap();
        let catalog = catalog();
        run.set_decision_mode("choose", DecisionMode::Orchestrator).unwrap();
        let job = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", job.attempt, items(&["a"])).unwrap();
        let old = run.begin_decision("choose", DecisionMode::Orchestrator).unwrap();
        run.retry("concepts").unwrap();
        let job = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", job.attempt, items(&["a"])).unwrap();
        assert!(run.decide("choose", old.attempt, DecisionMode::Orchestrator, Decision::Select(items(&["a"]))).is_err());
        let next = run.begin_decision("choose", DecisionMode::Orchestrator).unwrap();
        run.decide("choose", next.attempt, DecisionMode::Orchestrator, Decision::Select(items(&["a"]))).unwrap();
        assert_eq!(run.versions("choose")[0].origin, ResultOrigin::AutoSelected(DecisionMode::Orchestrator));
        let mut p = plan();
        p.decision_modes.insert("mesh".into(), DecisionMode::Lyra);
        assert!(p.validate().is_err());
    }

    #[test]
    fn paused_revision_preserves_completed_ancestors_and_old_results() {
        let mut p = plan();
        let mut other = p.steps[0].clone();
        other.id = "independent".into();
        p.steps.push(other);
        let mut run = Run::new(p).unwrap();
        let catalog = catalog();
        let concepts = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", concepts.attempt, items(&["a"])).unwrap();
        run.select("choose", items(&["a"])).unwrap();
        let old = run.begin("views", "images", &catalog).unwrap();
        let independent = run.begin("independent", "images", &catalog).unwrap();
        let mut action = run.step("views").unwrap().action.clone();
        if let Action::Generate { inputs, .. } = &mut action {
            inputs.insert("prompt".into(), Binding::Literal { value: json!("Corrected prompt") });
        }
        assert!(run.revise_action("views", "1", "2", action.clone()).is_err());
        run.pause();
        assert!(run.ready().is_empty());
        assert!(run.revise_action("views", "1", "2", action.clone()).is_err());
        run.complete("views", old.attempt, items(&["old-view"])).unwrap();
        assert!(run.approve("review").is_err());
        assert!(run.revise_action("views", "stale", "2", action.clone()).is_err());
        let mut invalid = action.clone();
        if let Action::Generate { inputs, .. } = &mut invalid {
            inputs.insert("references".into(), Binding::Artifacts { from: "mesh".into() });
        }
        assert!(run.revise_action("views", "1", "2", invalid).is_err());
        assert_eq!(run.plan().revision, "1");
        run.revise_action("views", "1", "2", action).unwrap();
        assert_eq!(run.previous_plans()[0].revision, "1");
        assert_eq!(run.state("choose"), Some(&State::Succeeded(items(&["a"]))));
        assert_eq!(run.versions("views")[0].artifacts, items(&["old-view"]));
        assert_eq!(run.state("review"), Some(&State::Pending));
        assert!(run.begin("views", "images", &catalog).is_err());
        run.complete("independent", independent.attempt, items(&["other"])).unwrap();
        assert_eq!(run.versions("independent")[0].definition_revision, "1");
        run.resume().unwrap();
        let next = run.begin("views", "images", &catalog).unwrap();
        assert_eq!(next.inputs["prompt"], json!("Corrected prompt"));
        assert!(run.complete("views", old.attempt, items(&["stale"])).is_err());
        run.complete("views", next.attempt, items(&["new-view"])).unwrap();
        assert_eq!(run.versions("views")[1].definition_revision, "2");
        assert_eq!(run.ready(), vec![Ready::Review("review".into())]);
    }

    #[test]
    fn cancellation_requires_terminal_confirmation_and_completion_can_win_race() {
        let mut run = Run::new(plan()).unwrap();
        let catalog = catalog();
        let job = run.begin("concepts", "images", &catalog).unwrap();
        assert!(run.confirm_cancelled("concepts", job.attempt).is_err());
        run.request_cancel("concepts", job.attempt).unwrap();
        assert!(run.paused());
        assert_eq!(run.state("concepts"), Some(&State::Running { attempt: job.attempt }));
        assert!(run.resume().is_err());
        assert!(run.retry("concepts").is_err());
        run.cancellation_refused("concepts", job.attempt).unwrap();
        run.resume().unwrap();
        run.request_cancel("concepts", job.attempt).unwrap();
        run.complete("concepts", job.attempt, items(&["finished"])).unwrap();
        assert!(run.confirm_cancelled("concepts", job.attempt).is_err());
        run.retry("concepts").unwrap();
        run.resume().unwrap();
        let next = run.begin("concepts", "images", &catalog).unwrap();
        run.request_cancel("concepts", next.attempt).unwrap();
        assert!(run.confirm_cancelled("concepts", job.attempt).is_err());
        run.confirm_cancelled("concepts", next.attempt).unwrap();
        assert_eq!(run.state("concepts"), Some(&State::Cancelled));
        assert!(run.complete("concepts", next.attempt, items(&["late"])).is_err());
        run.retry("concepts").unwrap();
        run.resume().unwrap();
        assert!(run.begin("concepts", "images", &catalog).is_ok());
    }

    #[test]
    fn pause_revokes_decisions_and_revising_work_requires_replay() {
        let mut p = plan();
        p.steps.push(Step {
            id: "work".into(), label: "Work".into(), after: vec![],
            action: Action::Agent { target: AgentTarget::Worker, access: AgentAccess::Work,
                instruction: "Import".into(), from: vec![], output: AgentOutput::Completion },
        });
        let mut run = Run::new(p).unwrap();
        let catalog = catalog();
        let job = run.begin("concepts", "images", &catalog).unwrap();
        run.complete("concepts", job.attempt, items(&["a"])).unwrap();
        run.set_decision_mode("choose", DecisionMode::Orchestrator).unwrap();
        let ticket = run.begin_decision("choose", DecisionMode::Orchestrator).unwrap();
        let work = run.begin_agent("work").unwrap();
        run.request_cancel("work", work.attempt).unwrap();
        run.confirm_cancelled("work", work.attempt).unwrap();
        let mut action = run.step("work").unwrap().action.clone();
        if let Action::Agent { instruction, .. } = &mut action { *instruction = "Reconcile and import".into(); }
        run.revise_action("work", "1", "2", action).unwrap();
        assert_eq!(run.state("work"), Some(&State::ReplayRequired));
        run.resume().unwrap();
        assert!(run.decide("choose", ticket.attempt, DecisionMode::Orchestrator, Decision::Select(items(&["a"]))).is_err());
        assert!(run.begin_agent("work").is_err());
        run.authorize_replay("work").unwrap();
        assert_eq!(run.begin_agent("work").unwrap().instruction, "Reconcile and import");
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
