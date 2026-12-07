//! Local owner-approved workflow definitions. Remote callers receive only
//! the generic catalog, never the executable graph or arbitrary bindings.
use std::{collections::{BTreeMap, BTreeSet}, fs, io::Read, path::PathBuf, sync::{Arc, Mutex}};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use lyra_protocol::generation::{Catalog, Control, Operation, Tab, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use crate::comfyui::ComfyUi;
use super::App;
#[path="installed_workflows.rs"]
mod installed_workflows;

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_WORKFLOWS: usize = 32;
const REFERENCE_PLACEHOLDER:&str="__lyra_reference__";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    node: String,
    input: String,
    #[serde(default,skip_serializing_if="is_false")]
    owner_reviewed:bool,
    #[serde(default,skip_serializing_if="is_false")]
    asset_list_json:bool,
}
fn is_false(value:&bool)->bool{!*value}

/// A registered workflow chooses an exact saved history list. No URLs,
/// arbitrary filesystem reads, custom extraction scripts or HTTP methods.
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OutputBinding{
    pub(super) node:String,
    pub(super) history_key:String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub(super) extension:Option<String>,
}
impl OutputBinding{
    fn valid(&self)->bool{
        fn token(s:&str)->bool{!s.is_empty()&&s.len()<=128&&s.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'))}
        token(&self.node)&&token(&self.history_key)
    }
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct TypedOutputBinding{
    node:String,
    history_key:String,
    extension:String,
    media_type:String,
}
#[derive(Clone,Debug)]
pub(super) struct OutputSpec{
    pub(super) media_type:String,
    pub(super) node:Option<String>,
    pub(super) history_key:String,
    pub(super) registered:Option<(String,String)>,
    pub(super) extension:String,
}
impl OutputSpec{
    pub(super) fn legacy_png()->Self{Self{media_type:"image/png".into(),node:None,history_key:"images".into(),registered:None,extension:"png".into()}}
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow {
    tab_id: String,
    tab_label: String,
    operation: Operation,
    graph: Value,
    bindings: BTreeMap<String, Binding>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    output:Option<OutputBinding>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    outputs:Vec<TypedOutputBinding>,
}

fn digest(value: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, value).as_ref().iter()
        .map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join("")
}

impl Workflow {
    fn revision(&self) -> Result<String, String> {
        let mut content = self.clone();
        content.operation.revision.clear();
        Ok(digest(&serde_json::to_vec(&content).map_err(|e| e.to_string())?))
    }

    fn output_specs(&self)->Result<Vec<OutputSpec>,String>{
        if !self.outputs.is_empty(){
            if self.output.is_some()||self.outputs.len()>32{return Err("Use either output or outputs (up to 32 bindings)".into());}
            let mut types=BTreeSet::new();let mut slots=BTreeSet::new();let mut result=Vec::new();
            for output in &self.outputs{
                let binding=OutputBinding{node:output.node.clone(),history_key:output.history_key.clone(),extension:Some(output.extension.clone())};
                if !binding.valid()||self.graph.get(&output.node).is_none()||
                    !lyra_protocol::generation::artifact_format(&output.media_type,&output.extension)||
                    !slots.insert((output.node.clone(),output.history_key.clone())){
                    return Err("Invalid or duplicate declared output slot".into());
                }
                types.insert(output.media_type.clone());
                result.push(OutputSpec{media_type:output.media_type.clone(),node:Some(output.node.clone()),history_key:output.history_key.clone(),registered:None,extension:output.extension.clone()});
            }
            if types!=self.operation.output_media_types.iter().cloned().collect::<BTreeSet<_>>(){return Err("Output bindings must match the advertised media types".into());}
            return Ok(result);
        }
        self.output_spec().map(|one|vec![one])
    }
    fn output_spec(&self)->Result<OutputSpec,String>{
        let kind=match self.operation.output_media_types.as_slice(){
            [kind] if lyra_protocol::generation::artifact_media_type(kind)=>kind,
            _=>return Err("Declare exactly one valid output media type".into()),
        };
        if let Some(output)=&self.output{
            if !output.valid()||self.graph.get(&output.node).is_none(){return Err("Invalid output binding or missing graph node".into());}
            let extension=output.extension.as_deref().or_else(||lyra_protocol::generation::legacy_artifact_extension(kind)).ok_or("Explicit output extension required")?;
            if !lyra_protocol::generation::artifact_format(kind,extension){return Err("Invalid output extension or media type".into());}
            return Ok(OutputSpec{media_type:kind.clone(),node:Some(output.node.clone()),history_key:output.history_key.clone(),registered:None,extension:extension.into()});
        }
        // Compatibility only: preserve old on-disk definitions and revisions.
        let extension=lyra_protocol::generation::legacy_artifact_extension(kind).ok_or("Declare an explicit output node, history key and extension")?;
        let (saver,key)=if kind=="image/png"{("SaveImage","images")}else{("SaveGLB","3d")};
        if !self.graph.as_object().is_some_and(|nodes|nodes.values().any(|node|node["class_type"]==saver)){
            return Err("Legacy workflow requires its standard save node; declare an explicit output binding instead".into());
        }
        Ok(OutputSpec{media_type:kind.clone(),node:None,history_key:key.into(),registered:None,extension:extension.into()})
    }
    fn needs_owner_review(&self)->bool{self.output.is_some()||!self.outputs.is_empty()||self.bindings.values().any(|b|b.owner_reviewed)}
    fn validate(&self) -> Result<(), String> {
        Catalog { schema_version: SCHEMA_VERSION, tabs: vec![Tab {
            id: self.tab_id.clone(), label: self.tab_label.clone(), operations: vec![self.operation.clone()],
        }] }.validate()?;
        ComfyUi::validate_graph(&self.graph)?;
        if self.operation.revision != self.revision()? {
            return Err("Workflow revision does not match approved definition".into());
        }
        self.output_specs()?;
        if self.bindings.len() != self.operation.fields.len() {
            return Err("Every exposed field must have exactly one binding".into());
        }
        let mut targets = BTreeSet::new();
        for field in &self.operation.fields {
            let binding = self.bindings.get(&field.id).ok_or("Missing workflow field binding")?;
            if !targets.insert((&binding.node, &binding.input)) {
                return Err("Duplicate workflow input target".into());
            }
            let node = self.graph.get(&binding.node).ok_or("Missing workflow node")?;
            let class = node["class_type"].as_str().ok_or("Missing node class")?;
            let value = node["inputs"].get(&binding.input).ok_or("Missing workflow node input")?;
            // Fixed graphs are owner-trusted, but callers must not be able to
            // turn an arbitrary custom-node string into a file path/command.
            // Expand this reviewed parameter surface as new adapters arrive.
            if binding.asset_list_json&&(!binding.owner_reviewed||!matches!(&field.control,Control::Assets{..})){
                return Err("JSON asset lists require an owner-reviewed asset field".into());
            }
            let permitted = if binding.owner_reviewed {
                // A local owner deliberately approves this exact mutable input.
                // Scalar values only; no graph edges or arbitrary file bindings.
                match &field.control{
                    Control::Text{..}|Control::Select{..}=>value.is_string(),
                    Control::Integer{..}=>value.is_i64()||value.is_u64(),
                    Control::Number{..}=>value.is_number(),
                    Control::Boolean=>value.is_boolean(),
                    Control::Assets{media_types,max_count}=>(*max_count==1||binding.asset_list_json)&&*max_count<=lyra_protocol::client_link::GENERATION_UPLOAD_MAX_COUNT as u32&&media_types.iter().all(|m|lyra_protocol::generation::artifact_media_type(m)||matches!(m.as_str(),"image/*"|"audio/*"|"video/*"))&&field.required&&value.as_str()==Some(REFERENCE_PLACEHOLDER),
                }
            }else{match (class, binding.input.as_str(), &field.control) {
                ("CLIPTextEncode", "text", Control::Text { .. }) => value.is_string(),
                ("EmptyLatentImage", "width" | "height" | "batch_size", Control::Integer { .. }) => value.is_i64(),
                ("KSampler", "seed" | "steps", Control::Integer { .. }) => value.is_i64() || value.is_u64(),
                ("KSampler", "cfg" | "denoise", Control::Number { .. }) => value.is_number(),
                ("KSampler", "sampler_name" | "scheduler", Control::Select { .. }) => value.is_string(),
                ("CheckpointLoaderSimple", "ckpt_name", Control::Select { .. }) => value.is_string(),
                ("LoadImage", "image", Control::Assets { media_types, max_count }) => *max_count==1&&media_types==&["image/png"]&&field.required&&value.as_str()==Some(REFERENCE_PLACEHOLDER),
                _ => false,
            }};
            if !permitted { return Err(format!("Unsupported mutable workflow field: {}", field.id)); }
        }
        Ok(())
    }

    fn bind(&self, values: &Map<String, Value>) -> Result<Value, String> {self.bind_references(values,&BTreeMap::new())}
    fn bind_references(&self, values: &Map<String, Value>, references:&BTreeMap<String,lyra_protocol::client_link::ReferenceFormat>) -> Result<Value, String> {
        self.validate()?;
        let normalized = self.operation.normalize_inputs(values)?;
        let mut graph = self.graph.clone();
        let mut used=BTreeSet::new();
        for (field, mut value) in normalized {
            let binding = self.bindings.get(&field).ok_or("Missing field binding")?;
            if let Some(Control::Assets{media_types,max_count})=self.operation.fields.iter().find(|f|f.id==field).map(|f|&f.control){
                let ids=value.as_array().filter(|a|!a.is_empty()&&a.len()<=*max_count as usize&&(binding.asset_list_json||a.len()==1)).ok_or("Invalid staged artifact count")?;
                let mut names=Vec::new();
                for item in ids{
                    let id=item.as_str().ok_or("Invalid artifact identity")?;
                    let format=references.get(id).ok_or("Missing admitted reference bytes")?;
                    if !format.valid()||!lyra_protocol::generation::asset_media_matches(media_types,&format.media_type)||id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)){
                        return Err("Incompatible staged artifact reference".into());
                    }
                    used.insert(id.to_owned());names.push(format!("{id}.{}",format.extension));
                }
                value=Value::String(if binding.asset_list_json{serde_json::to_string(&names).map_err(|e|e.to_string())?}else{names.remove(0)});
            }
            let target = graph.get_mut(&binding.node)
                .and_then(|node| node.get_mut("inputs"))
                .and_then(|inputs| inputs.get_mut(&binding.input))
                .ok_or("Missing approved graph target")?;
            *target = value;
        }
        if used.len()!=references.len()||references.keys().any(|id|!used.contains(id)){return Err("Unexpected unused reference bytes".into());}
        ComfyUi::validate_graph(&graph)?;
        Ok(graph)
    }

    fn check_inventory(&self, inventory: &Value) -> Result<(), String> {
        // The placeholder is accepted only at the registered asset binding.
        // At execution, the actual staged filename must be in live inventory.
        let placeholders=self.operation.fields.iter().filter(|f|matches!(&f.control,Control::Assets{..}))
            .map(|f|{let b=&self.bindings[&f.id];(b.node.clone(),b.input.clone())}).collect::<BTreeSet<_>>();
        validate_inventory_inner(&self.graph, inventory,&placeholders)?;
        for output in self.output_specs()?{
            if let Some(node)=output.node{
                let class=self.graph[&node]["class_type"].as_str().ok_or("Missing output node class")?;
                if inventory[class]["output_node"]!=true{return Err("Declared output must be a live ComfyUI output node".into());}
            }
        }
        // Every selectable option must exist in the current inventory, not
        // just the fixed default from the graph.
        for field in &self.operation.fields {
            let binding = &self.bindings[&field.id];
            let class = self.graph[&binding.node]["class_type"].as_str().ok_or("Missing node class")?;
            let spec = input_spec(inventory, class, &binding.input)?;
            match &field.control {
                Control::Select { choices } => {
                    let allowed = spec.get(0).and_then(Value::as_array).ok_or("Expected live choice list")?;
                    if choices.iter().any(|choice| !allowed.iter().any(|v| v.as_str() == Some(choice.value.as_str()))) {
                        return Err(format!("Unavailable choice in workflow field: {}", field.id));
                    }
                }
                Control::Integer { min, max } => check_bounds(spec, "INT", *min as f64, *max as f64)?,
                Control::Number { min, max } => check_bounds(spec, "FLOAT", *min, *max)?,
                Control::Text { .. } if spec.get(0).and_then(Value::as_str) == Some("STRING") => {},
                Control::Boolean if spec.get(0).and_then(Value::as_str)==Some("BOOLEAN")=>{},
                Control::Assets { .. } if binding.asset_list_json&&spec.get(0).and_then(Value::as_str)==Some("STRING")=>{},
                Control::Assets { .. } if !binding.asset_list_json&&(binding.owner_reviewed||class=="LoadImage"&&binding.input=="image")&&(spec.get(0).is_some_and(Value::is_array)||spec.get(0).and_then(Value::as_str)==Some("STRING")) => {},
                _ => return Err(format!("Incompatible live workflow field: {}", field.id)),
            }
        }
        Ok(())
    }
}

fn input_spec<'a>(inventory: &'a Value, class: &str, name: &str) -> Result<&'a Value, String> {
    let inputs = inventory.get(class).and_then(|node| node.get("input")).ok_or_else(|| format!("ComfyUI node unavailable: {class}"))?;
    inputs.get("required").and_then(|v| v.get(name))
        .or_else(|| inputs.get("optional").and_then(|v| v.get(name)))
        .ok_or_else(|| format!("ComfyUI input unavailable: {class}.{name}"))
}

fn check_bounds(spec: &Value, kind: &str, min: f64, max: f64) -> Result<(), String> {
    if spec.get(0).and_then(Value::as_str) != Some(kind) ||
        spec.get(1).and_then(|v| v.get("min")).and_then(Value::as_f64).is_some_and(|bound| min < bound) ||
        spec.get(1).and_then(|v| v.get("max")).and_then(Value::as_f64).is_some_and(|bound| max > bound) {
        return Err("Workflow numeric field exceeds live node bounds".into());
    }
    Ok(())
}

pub(super) fn validate_inventory(graph: &Value, inventory: &Value) -> Result<(), String> {validate_inventory_inner(graph,inventory,&BTreeSet::new())}
fn validate_inventory_inner(graph:&Value,inventory:&Value,placeholders:&BTreeSet<(String,String)>)->Result<(),String>{
    ComfyUi::validate_graph(graph)?;
    let nodes = graph.as_object().ok_or("Missing graph nodes")?;
    for (node_id,node) in nodes {
        let class = node["class_type"].as_str().ok_or("Missing node class")?;
        let definition = inventory.get(class).ok_or_else(|| format!("ComfyUI node unavailable: {class}"))?;
        let inputs = node["inputs"].as_object().ok_or("Missing node inputs")?;
        if let Some(required) = definition["input"]["required"].as_object() {
            if required.keys().any(|name| !inputs.contains_key(name)) {
                return Err(format!("Missing required input for ComfyUI node: {class}"));
            }
        }
        for (name, value) in inputs {
            let spec = input_spec(inventory, class, name)?;
            if placeholders.contains(&(node_id.clone(),name.clone()))&&value.as_str()==Some(REFERENCE_PLACEHOLDER){continue;}
            if let Some(choices) = spec.get(0).and_then(Value::as_array) {
                if !value.is_array() && !choices.contains(value) {
                    return Err(format!("Unavailable ComfyUI model or option: {class}.{name}"));
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    workflows: Vec<Workflow>,
}

impl Registry {
    fn catalog(&self) -> Result<Catalog, String> {
        if self.workflows.len() > MAX_WORKFLOWS { return Err("Too many registered workflows".into()); }
        let mut tabs = BTreeMap::<String, Tab>::new();
        for workflow in &self.workflows {
            workflow.validate()?;
            let tab = tabs.entry(workflow.tab_id.clone()).or_insert_with(|| Tab {
                id: workflow.tab_id.clone(), label: workflow.tab_label.clone(), operations: Vec::new(),
            });
            if tab.label != workflow.tab_label { return Err("Conflicting generation tab labels".into()); }
            tab.operations.push(workflow.operation.clone());
        }
        let catalog = Catalog { schema_version: SCHEMA_VERSION, tabs: tabs.into_values().collect() };
        catalog.validate()?;
        Ok(catalog)
    }
}

struct Observed{
    legacy:super::client_workflows::Inventory,
    raw:Value,
}
pub(super) struct Store {
    path: PathBuf,
    inventory: Mutex<Option<Observed>>,
}

impl Store {
    // This is advisory metadata, never a permission or a substitute for
    // live validation at dispatch. Persist it so reconnects/restarts don't
    // repeatedly start ComfyUI merely to display the workflow catalog.
    fn inventory_path(path:&std::path::Path)->PathBuf{path.with_extension("inventory.json")}
    fn read_inventory(path:&std::path::Path)->Option<Observed>{
        let file=fs::File::open(Self::inventory_path(path)).ok()?;
        let mut bytes=Vec::new();file.take(16*1024*1024+1).read_to_end(&mut bytes).ok()?;
        if bytes.len()>16*1024*1024{return None}
        let raw:Value=serde_json::from_slice(&bytes).ok()?;
        if !raw.is_object(){return None}
        Some(Observed{legacy:super::client_workflows::Inventory::observe(&raw),raw})
    }
    pub(super) fn new(path: PathBuf) -> Self {
        let inventory=Self::read_inventory(&path);
        Self { path, inventory: Mutex::new(inventory) }
    }

    pub(super) fn observe_inventory(&self, raw: &Value) -> Result<(), String> {
        if !raw.is_object(){return Err("Invalid ComfyUI inventory".into())}
        let mut inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        *inventory=Some(Observed{legacy:super::client_workflows::Inventory::observe(raw),raw:raw.clone()});
        // A cache write failure must not invalidate an otherwise valid live
        // observation or stop an active generation.
        if let Err(e)=lyra_workspace::storage::write_json(&Self::inventory_path(&self.path),raw){eprintln!("Generation inventory cache: {e}");}
        Ok(())
    }

    // Discovery is read-only and never starts a ComfyUI process. Serialize
    // the initial fetch so concurrent catalog/validation requests do not
    // repeatedly enumerate the entire live inventory.
    #[cfg(test)]
    pub(super) fn ensure_inventory(&self, fetch:impl FnOnce()->Result<Value,String>)->Result<(),String>{
        let mut inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        if inventory.is_none(){
            let raw=fetch()?;
            *inventory=Some(Observed{legacy:super::client_workflows::Inventory::observe(&raw),raw});
        }
        Ok(())
    }

    pub(super) fn has_inventory(&self)->Result<bool,String>{
        Ok(self.inventory.lock().map_err(|e|e.to_string())?.is_some())
    }
    pub(super) fn clear_inventory(&self) {
        if let Ok(mut inventory)=self.inventory.lock(){
            *inventory=None;
            if let Err(e)=fs::remove_file(Self::inventory_path(&self.path)){if e.kind()!=std::io::ErrorKind::NotFound{eprintln!("Clear generation inventory cache: {e}");}}
        }
    }

    pub(super) fn capabilities(&self,reference_upload:Value) -> Result<Value,String> {
        let catalog=self.catalog()?;
        let inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        Ok(serde_json::json!({"catalog":catalog,"inventory_status":if inventory.is_some(){"last_observed"}else{"unknown"},
            "inventory":inventory.as_ref().map(|i|&i.legacy),"client_graph_policy":"checkpoint_png_v1","generation_references":true,"reference_upload":reference_upload}))
    }

    pub(super) fn validate_client(&self, graph:&Value)->Result<super::client_workflows::Checked,String>{
        let inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        let inventory=inventory.as_ref().ok_or("Refresh ComfyUI inventory in Compute first")?;
        super::client_workflows::validate(graph,&inventory.legacy)
    }

    pub(super) fn installed_capabilities(&self)->Result<Value,String>{
        let inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        inventory.as_ref().map(|i|installed_workflows::inventory(&i.raw)).transpose().map(|v|v.unwrap_or(Value::Null))
    }
    pub(super) fn validate_installed(&self,graph:&Value)->Result<installed_workflows::Checked,String>{
        let inventory=self.inventory.lock().map_err(|e|e.to_string())?;
        installed_workflows::validate(graph,&inventory.as_ref().ok_or("Installed node inventory unavailable")?.raw)
    }
    pub(super) fn check_live_installed(graph:&Value,raw:&Value)->Result<installed_workflows::Checked,String>{
        installed_workflows::validate(graph,raw)
    }

    fn load(&self) -> Result<Registry, String> {
        let file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
            Err(error) => return Err(error.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_FILE { return Err("Workflow registry too large".into()); }
        let registry: Registry = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        registry.catalog()?;
        Ok(registry)
    }

    pub(super) fn catalog(&self) -> Result<Catalog, String> { self.load()?.catalog() }

    // Mutations are serialized by the shared Compute admission guard.
    fn persist(&self, registry: &Registry) -> Result<(), String> {
        registry.catalog()?;
        if serde_json::to_vec(registry).map_err(|e| e.to_string())?.len() > MAX_FILE {
            return Err("Workflow registry too large".into());
        }
        lyra_workspace::storage::write_json(&self.path, registry).map_err(|e| e.to_string())
    }

    fn register(&self, mut workflow: Workflow, expected_revision: Option<String>, inventory: &Value, confirm_owner_review:bool) -> Result<(), String> {
        if workflow.needs_owner_review()&&!confirm_owner_review{return Err("Review the custom output and every mutable input on Compute; explicit owner confirmation is required".into());}
        workflow.operation.revision = workflow.revision()?;
        workflow.validate()?;
        workflow.check_inventory(inventory)?;
        let mut registry = self.load()?;
        let old = registry.workflows.iter().position(|w| w.operation.id == workflow.operation.id);
        match old {
            Some(index) if expected_revision.as_deref() == Some(registry.workflows[index].operation.revision.as_str()) => {
                registry.workflows[index] = workflow;
            }
            None if expected_revision.is_none() => registry.workflows.push(workflow),
            _ => return Err("Workflow changed; refresh the registry before replacing".into()),
        }
        self.persist(&registry)
    }

    fn remove(&self, id: &str, revision: &str) -> Result<(), String> {
        let mut registry = self.load()?;
        let index = registry.workflows.iter().position(|w| w.operation.id == id && w.operation.revision == revision)
            .ok_or("Workflow revision unavailable")?;
        registry.workflows.remove(index);
        self.persist(&registry)
    }

    pub(super) fn output_specs(&self,id:&str,revision:&str)->Result<Vec<OutputSpec>,String>{
        let registry=self.load()?;
        let mut outputs=registry.workflows.iter().find(|w|w.operation.id==id&&w.operation.revision==revision).ok_or("Registered workflow revision unavailable")?.output_specs()?;
        for output in &mut outputs{output.registered=Some((id.into(),revision.into()));}
        Ok(outputs)
    }
    pub(super) fn check_live_registration(&self,id:&str,revision:&str,inventory:&Value)->Result<(),String>{
        let registry=self.load()?;
        let workflow=registry.workflows.iter().find(|w|w.operation.id==id&&w.operation.revision==revision).ok_or("Registered workflow revision unavailable")?;
        workflow.check_inventory(inventory)
    }
    pub(super) fn prepare(&self, id: &str, revision: &str, values: &Map<String, Value>) -> Result<Value, String> {
        let registry = self.load()?;
        let workflow = registry.workflows.iter().find(|w| w.operation.id == id && w.operation.revision == revision)
            .ok_or("Registered workflow revision unavailable")?;
        workflow.bind(values)
    }
    pub(super) fn prepare_references(&self,id:&str,revision:&str,values:&Map<String,Value>,references:&BTreeMap<String,lyra_protocol::client_link::ReferenceFormat>)->Result<Value,String>{
        let registry=self.load()?;
        let workflow=registry.workflows.iter().find(|w|w.operation.id==id&&w.operation.revision==revision).ok_or("Registered workflow revision unavailable")?;
        workflow.bind_references(values,references)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    RefreshInventory,
    Register { workflow: Workflow, expected_revision: Option<String>, #[serde(default)] confirm_owner_review:bool },
    Remove { id: String, revision: String },
}

type HttpError = (StatusCode, String);
fn internal(error: impl std::fmt::Display) -> HttpError { (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()) }

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/local/generation-workflows", get(read).post(change))
        .route("/local/generation-capabilities", get(capabilities))
}

async fn read(State(app): State<Arc<App>>) -> Result<Json<Catalog>, HttpError> {
    tokio::task::spawn_blocking(move || app.generation_workflows.catalog())
        .await.map_err(internal)?.map(Json).map_err(internal)
}

async fn capabilities(State(app): State<Arc<App>>) -> Result<Json<Value>, HttpError> {
    tokio::task::spawn_blocking(move || {
        let mut value=app.generation_workflows.capabilities(app.comfyui_service.reference_upload_capability()?)?;
        value["output_limits"]=app.comfyui_service.output_capability()?;
        if app.comfyui_service.autonomous_enabled()?{
            value["client_graph_policy"]=serde_json::json!(lyra_protocol::client_link::INSTALLED_GRAPH_POLICY);
            value["installed_nodes"]=app.generation_workflows.installed_capabilities()?;
        }
        Ok::<_,String>(value)
    })
        .await.map_err(internal)?.map(Json).map_err(internal)
}

async fn change(State(app): State<Arc<App>>, Json(change): Json<Change>) -> Result<StatusCode, HttpError> {
    // Local owner only via local_only. No remote graph registration route.
    tokio::spawn(async move {
        let _admission = app.context_admission.try_lock()
            .map_err(|_| (StatusCode::CONFLICT, "Compute is busy".into()))?;
        if app.task.borrow().busy() || app.other_scope_busy() {
            return Err((StatusCode::CONFLICT, "Wait for active work before changing workflows".into()));
        }
        let store = app.clone();
        tokio::task::spawn_blocking(move || {
            if store.task.borrow().closed() { return Err("Compute is stopping".into()); }
            match change {
                Change::RefreshInventory => {
                    let client=store.comfyui_service.inventory_client()?.ok_or("Start ComfyUI in System before refreshing inventory")?;
                    client.health()?;
                    store.generation_workflows.observe_inventory(&client.object_info()?)
                }
                Change::Register { workflow, expected_revision, confirm_owner_review } => {
                    // Start the configured ComfyUI in the local System panel
                    // to verify installed nodes/models without running a graph.
                    let client = store.comfyui_service.inventory_client()?.ok_or("Start ComfyUI in System before registering a workflow")?;
                    client.health()?;
                    let inventory = client.object_info()?;
                    store.generation_workflows.observe_inventory(&inventory)?;
                    store.generation_workflows.register(workflow, expected_revision, &inventory,confirm_owner_review)
                }
                Change::Remove { id, revision } => store.generation_workflows.remove(&id, &revision),
            }
        }).await.map_err(internal)?.map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        Ok(StatusCode::NO_CONTENT)
    }).await.map_err(internal)?
}

#[cfg(test)]
mod tests {
    #[test]
    fn generation_inventory_survives_restart_until_explicit_clear(){
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("workflows.json");
        let store=Store::new(path.clone());
        store.observe_inventory(&inventory()).unwrap();
        drop(store);
        let reopened=Store::new(path.clone());
        assert!(reopened.has_inventory().unwrap());
        assert_eq!(reopened.capabilities(serde_json::json!({})).unwrap()["inventory_status"],"last_observed");
        reopened.clear_inventory();drop(reopened);
        assert!(!Store::new(path).has_inventory().unwrap());
    }
    #[test]
    fn inventory_discovery_is_lazy_and_retries_after_failure_or_clear(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("workflows.json"));
        assert!(store.ensure_inventory(||Err("offline".into())).is_err());
        assert_eq!(store.capabilities(serde_json::json!({})).unwrap()["inventory_status"],"unknown");
        store.ensure_inventory(||Ok(serde_json::json!({}))).unwrap();
        store.ensure_inventory(||panic!("cached inventory should be reused")).unwrap();
        assert_eq!(store.capabilities(serde_json::json!({})).unwrap()["inventory_status"],"last_observed");
        store.clear_inventory();
        store.ensure_inventory(||Ok(serde_json::json!({}))).unwrap();
    }

    use super::*;
    use serde_json::json;

    fn workflow() -> Workflow {
        serde_json::from_str(include_str!("../../fixtures/comfyui-workflow.json")).unwrap()
    }

    fn inventory() -> Value {
        json!({
            "CheckpointLoaderSimple":{"input":{"required":{"ckpt_name":[["example.safetensors"]]}}},
            "CLIPTextEncode":{"input":{"required":{"text":["STRING"],"clip":["CLIP"]}}},
            "EmptyLatentImage":{"input":{"required":{"width":["INT",{"min":16,"max":4096}],"height":["INT",{"min":16,"max":4096}],"batch_size":["INT",{"min":1,"max":64}]}}},
            "KSampler":{"input":{"required":{"model":["MODEL"],"positive":["CONDITIONING"],"negative":["CONDITIONING"],"latent_image":["LATENT"],"seed":["INT",{"min":0}],"steps":["INT",{"min":1,"max":10000}],"cfg":["FLOAT",{"min":0,"max":100}],"sampler_name":[["euler"]],"scheduler":[["normal"]],"denoise":["FLOAT",{"min":0,"max":1}]}}},
            "VAEDecode":{"input":{"required":{"samples":["LATENT"],"vae":["VAE"]}}},
            "SaveImage":{"input":{"required":{"images":["IMAGE"],"filename_prefix":["STRING"]}}}
        })
    }

    #[test]
    fn registry_persists_catalog_binds_only_approved_parameters_and_rejects_stale_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("workflows.json"));
        assert!(store.catalog().unwrap().tabs.is_empty());
        store.register(workflow(), None, &inventory(),false).unwrap();
        let catalog = store.catalog().unwrap();
        let op = &catalog.tabs[0].operations[0];
        let revision = op.revision.clone();
        let graph = store.prepare(&op.id, &revision, json!({"prompt":"tree"}).as_object().unwrap()).unwrap();
        assert_eq!(graph["2"]["inputs"]["text"], "tree");
        assert_eq!(graph["7"]["inputs"]["filename_prefix"], "Lyra");
        assert!(store.prepare(&op.id, &revision, json!({"prompt":"tree","filename_prefix":"x"}).as_object().unwrap()).is_err());
        assert!(store.register(workflow(), None, &inventory(),false).is_err());
        let mut changed = workflow();
        changed.operation.label = "New label".into();
        store.register(changed, Some(revision.clone()), &inventory(),false).unwrap();
        assert!(store.prepare(&op.id, &revision, json!({"prompt":"tree"}).as_object().unwrap()).is_err());
        let new_revision = store.catalog().unwrap().tabs[0].operations[0].revision.clone();
        assert_ne!(revision, new_revision);
        assert!(store.remove(&op.id, &revision).is_err());
        store.remove(&op.id, &new_revision).unwrap();
        assert!(store.catalog().unwrap().tabs.is_empty());
    }

    #[test]
    fn reference_binding_accepts_only_admitted_digest_and_live_staged_filename(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("workflows.json"));
        let w:Workflow=serde_json::from_str(include_str!("../../fixtures/comfyui-reference-workflow.json")).unwrap();
        let mut inv=inventory();
        inv["LoadImage"]=json!({"input":{"required":{"image":[[]]}}});
        inv["VAEEncode"]=json!({"input":{"required":{"pixels":["IMAGE"],"vae":["VAE"]}}});
        store.register(w.clone(),None,&inv,false).unwrap();
        let cat=store.catalog().unwrap();let op=&cat.tabs[0].operations[0];
        let id="a".repeat(64);let values=json!({"prompt":"forest guardian","reference":[id]});
        let ids=BTreeMap::from([(id.clone(),lyra_protocol::client_link::ReferenceFormat::png())]);
        assert!(store.prepare(&op.id,&op.revision,values.as_object().unwrap()).is_err());
        let graph=store.prepare_references(&op.id,&op.revision,values.as_object().unwrap(),&ids).unwrap();
        assert_eq!(graph["4"]["inputs"]["image"],format!("{id}.png"));
        assert!(validate_inventory(&graph,&inv).is_err());
        inv["LoadImage"]["input"]["required"]["image"]=json!([[format!("{id}.png")]]);
        validate_inventory(&graph,&inv).unwrap();
        let wrong=json!({"prompt":"x","reference":["other.png"]});
        assert!(store.prepare_references(&op.id,&op.revision,wrong.as_object().unwrap(),&ids).is_err());
        let extra=BTreeMap::from([(id,lyra_protocol::client_link::ReferenceFormat::png()),("b".repeat(64),lyra_protocol::client_link::ReferenceFormat::png())]);
        assert!(store.prepare_references(&op.id,&op.revision,values.as_object().unwrap(),&extra).is_err());
        let mut unsafe_workflow=w;unsafe_workflow.graph["4"]["inputs"]["image"]=json!("../private.png");
        assert!(store.register(unsafe_workflow,Some(op.revision.clone()),&inv,false).is_err());
    }
    #[test]
    fn custom_staged_artifact_binding_checks_declared_type(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("workflows.json"));
        let mut w:Workflow=serde_json::from_str(include_str!("../../fixtures/comfyui-reference-workflow.json")).unwrap();
        w.graph["4"]["class_type"]=json!("CustomArtifactLoader");
        w.bindings.get_mut("reference").unwrap().owner_reviewed=true;
        w.operation.fields.iter_mut().find(|f|f.id=="reference").unwrap().control=Control::Assets{media_types:vec!["application/x-motion".into()],max_count:1};
        let mut inv=inventory();
        inv["CustomArtifactLoader"]=json!({"input":{"required":{"image":["STRING"]}}});
        inv["VAEEncode"]=json!({"input":{"required":{"pixels":["IMAGE"],"vae":["VAE"]}}});
        assert!(store.register(w.clone(),None,&inv,false).is_err());
        store.register(w,None,&inv,true).unwrap();
        let catalog=store.catalog().unwrap();let op=&catalog.tabs[0].operations[0];
        let id="a".repeat(64);let values=json!({"prompt":"tree","reference":[id]});
        let refs=BTreeMap::from([(id.clone(),lyra_protocol::client_link::ReferenceFormat{media_type:"application/x-motion".into(),extension:"motion".into()})]);
        let graph=store.prepare_references(&op.id,&op.revision,values.as_object().unwrap(),&refs).unwrap();
        assert_eq!(graph["4"]["inputs"]["image"],format!("{id}.motion"));
        let wrong=BTreeMap::from([(id,lyra_protocol::client_link::ReferenceFormat::png())]);
        assert!(store.prepare_references(&op.id,&op.revision,values.as_object().unwrap(),&wrong).is_err());
    }
    #[test]
    fn multiple_output_slots_and_json_file_list_are_declarative(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("workflows.json"));
        let mut w:Workflow=serde_json::from_str(include_str!("../../fixtures/comfyui-reference-workflow.json")).unwrap();
        w.graph["4"]["class_type"]=json!("CustomArtifactLoader");
        let binding=w.bindings.get_mut("reference").unwrap();binding.owner_reviewed=true;binding.asset_list_json=true;
        w.operation.fields.iter_mut().find(|f|f.id=="reference").unwrap().control=Control::Assets{media_types:vec!["application/x-motion".into(),"image/png".into()],max_count:2};
        w.operation.output_media_types=vec!["application/x-motion".into(),"image/png".into()];
        let save=w.graph.as_object().unwrap().iter().find(|(_,n)|n["class_type"]=="SaveImage").unwrap().0.clone();
        w.outputs=vec![
            TypedOutputBinding{node:save.clone(),history_key:"images".into(),extension:"png".into(),media_type:"image/png".into()},
            TypedOutputBinding{node:save,history_key:"motions".into(),extension:"motion".into(),media_type:"application/x-motion".into()}
        ];
        let mut inv=inventory();
        inv["CustomArtifactLoader"]=json!({"input":{"required":{"image":["STRING"]}}});
        inv["VAEEncode"]=json!({"input":{"required":{"pixels":["IMAGE"],"vae":["VAE"]}}});
        inv["SaveImage"]["output_node"]=json!(true);
        assert!(store.register(w.clone(),None,&inv,false).is_err());
        let mut bad=w.clone();bad.outputs[1]=bad.outputs[0].clone();
        assert!(store.register(bad,None,&inv,true).is_err());
        let mut bad=w.clone();bad.operation.output_media_types.pop();
        assert!(store.register(bad,None,&inv,true).is_err());
        store.register(w,None,&inv,true).unwrap();
        let cat=store.catalog().unwrap();let op=&cat.tabs[0].operations[0];
        let specs=store.output_specs(&op.id,&op.revision).unwrap();assert_eq!(specs.len(),2);assert_eq!(specs[1].extension,"motion");
        let a="a".repeat(64);let b="b".repeat(64);
        let refs=BTreeMap::from([(a.clone(),lyra_protocol::client_link::ReferenceFormat::png()),(b.clone(),lyra_protocol::client_link::ReferenceFormat{media_type:"application/x-motion".into(),extension:"motion".into()})]);
        let values=json!({"prompt":"tree","reference":[b,a]});
        let graph=store.prepare_references(&op.id,&op.revision,values.as_object().unwrap(),&refs).unwrap();
        let names:Vec<String>=serde_json::from_str(graph["4"]["inputs"]["image"].as_str().unwrap()).unwrap();
        assert_eq!(names,vec![format!("{b}.motion"),format!("{a}.png")]);
    }
    #[test]
    fn declarative_output_and_reviewed_binding_do_not_require_known_node_classes(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("workflows.json"));
        let mut w=workflow();
        w.graph["2"]["class_type"]=json!("CustomPrompt");
        w.graph["7"]["class_type"]=json!("CustomSave");
        w.bindings.get_mut("prompt").unwrap().owner_reviewed=true;
        w.output=Some(OutputBinding{node:"7".into(),history_key:"generated_meshes".into(),extension:None});
        let mut inv=inventory();
        inv["CustomPrompt"]=inv["CLIPTextEncode"].clone();
        inv["CustomSave"]=inv["SaveImage"].clone();
        inv["CustomSave"]["output_node"]=json!(true);
        assert!(store.register(w.clone(),None,&inv,false).is_err());
        let mut invalid=w.clone();invalid.output.as_mut().unwrap().history_key="../bad".into();
        assert!(store.register(invalid,None,&inv,true).is_err());
        w.operation.output_media_types=vec!["application/x-custom-motion".into()];
        w.output.as_mut().unwrap().extension=Some("motion".into());
        store.register(w,None,&inv,true).unwrap();
        let catalog=store.catalog().unwrap();let op=&catalog.tabs[0].operations[0];
        let output=store.output_specs(&op.id,&op.revision).unwrap().remove(0);
        assert_eq!(output.node.as_deref(),Some("7"));assert_eq!(output.history_key,"generated_meshes");assert_eq!(output.extension,"motion");assert_eq!(output.media_type,"application/x-custom-motion");
        assert!(store.check_live_registration(&op.id,&op.revision,&inv).is_ok());
        inv["CustomSave"]["output_node"]=json!(false);
        assert!(store.check_live_registration(&op.id,&op.revision,&inv).is_err());
        let graph=store.prepare(&op.id,&op.revision,json!({"prompt":"tree"}).as_object().unwrap()).unwrap();
        assert_eq!(graph["2"]["inputs"]["text"],"tree");
        assert_eq!(graph["7"]["inputs"]["filename_prefix"],"Lyra");
    }
    #[test]
    fn registration_rejects_unavailable_model_and_unreviewed_mutable_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("workflows.json"));
        let mut invalid = workflow();
        invalid.graph["1"]["inputs"]["ckpt_name"] = json!("missing.safetensors");
        assert!(store.register(invalid, None, &inventory(),false).is_err());
        let mut invalid = workflow();
        invalid.bindings.get_mut("prompt").unwrap().node = "7".into();
        invalid.bindings.get_mut("prompt").unwrap().input = "filename_prefix".into();
        assert!(store.register(invalid, None, &inventory(),false).is_err());
        assert!(store.catalog().unwrap().tabs.is_empty());
    }
}
