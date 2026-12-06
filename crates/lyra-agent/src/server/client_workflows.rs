//! Deliberately narrow client-supplied workflow policy. This is not a
//! Python/OS sandbox. Trust the locally installed ComfyUI and model files.
//! Only a dedicated process with custom/API nodes disabled may execute this.
use std::collections::{BTreeMap, BTreeSet};
use serde::Serialize;
use serde_json::{Value, json};

const MAX_NODES: usize = 16;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Input {
    Link(&'static str),
    Text,
    Model,
    Integer(u64, u64),
    Number(f64, f64),
    Choice,
    Prefix,
}
use Input::*;

struct Spec {
    inputs: &'static [(&'static str, Input)],
    outputs: &'static [&'static str],
}

const CLASSES: &[&str] = &["CheckpointLoaderSimple", "CLIPTextEncode", "EmptyLatentImage", "KSampler", "VAEDecode", "SaveImage"];

fn spec(class: &str) -> Option<Spec> {
    let (inputs, outputs): (&[_], &[_]) = match class {
        "CheckpointLoaderSimple" => (&[("ckpt_name", Model)], &["MODEL","CLIP","VAE"]),
        "CLIPTextEncode" => (&[("text", Text),("clip", Link("CLIP"))], &["CONDITIONING"]),
        "EmptyLatentImage" => (&[("width",Integer(256,1536)),("height",Integer(256,1536)),("batch_size",Integer(1,5))], &["LATENT"]),
        "KSampler" => (&[("model",Link("MODEL")),("positive",Link("CONDITIONING")),("negative",Link("CONDITIONING")),
            ("latent_image",Link("LATENT")),("seed",Integer(0,9_007_199_254_740_991)),("steps",Integer(1,50)),
            ("cfg",Number(0.,20.)),("sampler_name",Choice),("scheduler",Choice),("denoise",Number(0.,1.))], &["LATENT"]),
        "VAEDecode" => (&[("samples",Link("LATENT")),("vae",Link("VAE"))], &["IMAGE"]),
        "SaveImage" => (&[("images",Link("IMAGE")),("filename_prefix",Prefix)], &[]),
        _ => return None,
    };
    Some(Spec { inputs, outputs })
}

fn model_name(name: &str) -> bool {
    name.len() <= 512 && name.to_ascii_lowercase().ends_with(".safetensors")
        && name.split(['/', '\\']).all(|part| !part.is_empty() && !matches!(part,"."|"..")
            && !part.ends_with(['.',' ']) && !part.chars().any(|c| c.is_control() || matches!(c,':'|'<'|'>'|'|'|'?'|'*'|'"')))
}

fn choices<'a>(inventory: &'a Value, class: &str, input: &str) -> Option<&'a Vec<Value>> {
    inventory.get(class)?.get("input")?.get("required")?.get(input)?.get(0)?.as_array()
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Inventory {
    /// This is last observed metadata, not current availability or a grant.
    nodes: Vec<Node>,
    models: Vec<ModelEntry>,
}

#[derive(Clone, Debug, Serialize)]
struct Node {
    class_type: String,
    inputs: BTreeMap<String, Value>,
    outputs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct ModelEntry {
    loader: String,
    input: String,
    name: String,
    client_workflow_supported: bool,
}

impl Inventory {
    pub(super) fn observe(raw: &Value) -> Self {
        let mut result = Self::default();
        for class in CLASSES {
            let Some(def) = spec(class) else { continue };
            if raw.get(*class).is_none() { continue; }
            let mut fields = BTreeMap::new();
            for (name, kind) in def.inputs {
                let value = match kind {
                    Link(ty) => json!({"kind":"link","type":ty}),
                    Text => json!({"kind":"text","max_length":8192}),
                    Integer(min,max) => json!({"kind":"integer","min":min,"max":max}),
                    Number(min,max) => json!({"kind":"number","min":min,"max":max}),
                    Model => json!({"kind":"model","format":"safetensors"}),
                    Choice => json!({"kind":"select","choices":choices(raw,class,name).into_iter().flatten()
                        .filter_map(Value::as_str).filter(|s| s.len()<=128&&!s.chars().any(char::is_control))
                        .take(128).collect::<Vec<_>>()}),
                    Prefix => json!({"kind":"managed","value":"Lyra"}),
                };
                fields.insert((*name).to_owned(),value);
            }
            result.nodes.push(Node {class_type:(*class).into(),inputs:fields,outputs:def.outputs.iter().map(|s|(*s).into()).collect()});
        }
        // Expose model/component IDs from known loader choice fields only.
        // Never send raw object_info, Python module locations or absolute paths.
        for (loader,input) in [("CheckpointLoaderSimple","ckpt_name"),("UNETLoader","unet_name"),
            ("CLIPLoader","clip_name"),("DualCLIPLoader","clip_name1"),("DualCLIPLoader","clip_name2"),
            ("VAELoader","vae_name"),("LoraLoader","lora_name"),("ControlNetLoader","control_net_name"),
            ("UpscaleModelLoader","model_name")] {
            if let Some(values) = choices(raw,loader,input) {
                for name in values.iter().filter_map(Value::as_str).filter(|name| model_name(name)).take(256) {
                    result.models.push(ModelEntry {loader:loader.into(),input:input.into(),name:name.into(),
                        client_workflow_supported:loader=="CheckpointLoaderSimple"});
                }
            }
        }
        result
    }

    fn has_node(&self, class: &str) -> bool { self.nodes.iter().any(|n| n.class_type==class) }

    fn has_model(&self, name: &str) -> bool {
        self.models.iter().any(|m| m.client_workflow_supported && m.name==name)
    }

    fn has_choice(&self, class: &str, input: &str, value: &str) -> bool {
        self.nodes.iter().find(|n|n.class_type==class).and_then(|n|n.inputs.get(input))
            .and_then(|v|v["choices"].as_array()).is_some_and(|choices|choices.iter().any(|v|v.as_str()==Some(value)))
    }
}

fn node_id(id: &str) -> bool { !id.is_empty() && id.len() <= 12 && id.bytes().all(|b|b.is_ascii_digit()) }

/// Immutable checked graph. The public validator always overwrites output
/// names; downloaded JSON can never choose an output directory.
#[derive(Clone)]
pub(super) struct Checked {
    graph: Value,
}
impl Checked {
    pub(super) fn graph(&self) -> &Value { &self.graph }
    pub(super) fn into_graph(self) -> Value { self.graph }
    pub(super) fn revision(&self) -> Result<String,String> {
        let bytes=serde_json::to_vec(&self.graph).map_err(|e|e.to_string())?;
        Ok(ring::digest::digest(&ring::digest::SHA256,&bytes).as_ref().iter()
            .map(|b|format!("{b:02x}")).collect::<Vec<_>>().join(""))
    }
}

pub(super) fn validate(graph: &Value, inventory: &Inventory) -> Result<Checked,String> {
    if serde_json::to_vec(graph).map_err(|e|e.to_string())?.len()>256*1024 {
        return Err("Client workflow too large".into());
    }
    let nodes=graph.as_object().ok_or("Expected API-format ComfyUI graph")?;
    if nodes.is_empty()||nodes.len()>MAX_NODES {return Err("Invalid client workflow node count".into());}
    let mut counts=BTreeMap::<&str,usize>::new();
    let mut edges=BTreeMap::<&str,Vec<&str>>::new();
    let mut normalized=graph.clone();
    let mut save=None;
    for (id,node) in nodes {
        if !node_id(id) || node.as_object().is_none_or(|o|o.keys().any(|key|!["class_type","inputs","_meta"].contains(&key.as_str()))) {
            return Err("Invalid client workflow node".into());
        }
        let class=node["class_type"].as_str().ok_or("Missing class type")?;
        let def=spec(class).ok_or("Node not allowed in client workflows")?;
        if !inventory.has_node(class) {return Err(format!("Node unavailable: {class}"));}
        *counts.entry(class).or_default()+=1;
        let inputs=node["inputs"].as_object().ok_or("Missing node inputs")?;
        if inputs.len()!=def.inputs.len() {return Err(format!("Unexpected inputs for {class}"));}
        let mut dependencies=Vec::new();
        for (name,kind) in def.inputs {
            let value=inputs.get(*name).ok_or("Missing client workflow input")?;
            let valid=match kind {
                Link(expected)=>{
                    let link=value.as_array().filter(|a|a.len()==2).ok_or("Expected typed node link")?;
                    let target=link[0].as_str().ok_or("Invalid link node ID")?;
                    let slot=link[1].as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("Invalid output slot")?;
                    let source=nodes.get(target).and_then(|n|n["class_type"].as_str()).and_then(spec).ok_or("Missing or forbidden link source")?;
                    dependencies.push(target);
                    source.outputs.get(slot)==Some(expected)
                }
                Text=>value.as_str().is_some_and(|s|s.chars().count()<=8192),
                Model=>value.as_str().is_some_and(|s|model_name(s)&&inventory.has_model(s)),
                Integer(min,max)=>value.as_u64().is_some_and(|n|(*min..=*max).contains(&n)),
                Number(min,max)=>value.as_f64().is_some_and(|n|n.is_finite()&&(*min..=*max).contains(&n)),
                Choice=>value.as_str().is_some_and(|s|inventory.has_choice(class,name,s)),
                Prefix=>value.is_string(),
            };
            if !valid {return Err(format!("Invalid client workflow input: {class}.{name}"));}
        }
        if class=="EmptyLatentImage" {
            let w=inputs["width"].as_u64().unwrap();
            let h=inputs["height"].as_u64().unwrap();
            let b=inputs["batch_size"].as_u64().unwrap();
            if w%8!=0||h%8!=0||w*h*b>MAX_PIXELS {return Err("Client workflow pixel/batch budget exceeded".into());}
        }
        if class=="SaveImage" {
            save=Some(id.as_str());
            normalized[id]["inputs"]["filename_prefix"]=json!("Lyra");
        }
        normalized[id].as_object_mut().unwrap().remove("_meta");
        edges.insert(id,dependencies);
    }
    for class in CLASSES {
        let count=counts.get(class).copied().unwrap_or(0);
        if (class==&"CLIPTextEncode" && !(1..=2).contains(&count)) || (class!=&"CLIPTextEncode" && count!=1) {
            return Err("Client workflow requires one bounded checkpoint image graph".into());
        }
    }
    fn visit<'a>(id:&'a str,edges:&BTreeMap<&'a str,Vec<&'a str>>,visiting:&mut BTreeSet<&'a str>,done:&mut BTreeSet<&'a str>)->Result<(),String>{
        if done.contains(id){return Ok(());}
        if !visiting.insert(id){return Err("Client workflow contains a cycle".into());}
        for dep in edges.get(id).ok_or("Missing graph dependency")? {visit(dep,edges,visiting,done)?;}
        visiting.remove(id);done.insert(id);Ok(())
    }
    let mut done=BTreeSet::new();
    visit(save.ok_or("Missing saved output")?,&edges,&mut BTreeSet::new(),&mut done)?;
    if done.len()!=nodes.len(){return Err("Disconnected client workflow nodes".into());}
    Ok(Checked{graph:normalized})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture()->Value {serde_json::from_str::<Value>(include_str!("../../fixtures/comfyui-workflow.json")).unwrap()["graph"].clone()}
    fn inventory()->Inventory {
        let mut raw=json!({});
        for class in CLASSES {raw[*class]=json!({"input":{"required":{}}});}
        raw["CheckpointLoaderSimple"]["input"]["required"]["ckpt_name"]=json!([["example.safetensors","../bad.safetensors","evil.ckpt"]]);
        raw["KSampler"]["input"]["required"]["sampler_name"]=json!([["euler"]]);
        raw["KSampler"]["input"]["required"]["scheduler"]=json!([["normal"]]);
        Inventory::observe(&raw)
    }
    #[test]
    fn valid_graph_is_normalized_and_output_path_is_owned() {
        let mut graph=fixture();
        graph["7"]["inputs"]["filename_prefix"]=json!("../../private");
        graph["2"]["_meta"]=json!({"title":"untrusted"});
        let checked=validate(&graph,&inventory()).unwrap();
        assert_eq!(checked.graph()["7"]["inputs"]["filename_prefix"],"Lyra");
        assert!(checked.graph()["2"].get("_meta").is_none());
        assert_eq!(checked.revision().unwrap(),validate(&fixture(),&inventory()).unwrap().revision().unwrap());
    }
    #[test]
    fn rejects_custom_nodes_unavailable_models_bad_links_and_resource_abuse(){
        let mut graph=fixture();graph["2"]["class_type"]=json!("ArbitraryPython");
        assert!(validate(&graph,&inventory()).is_err());
        let mut graph=fixture();graph["1"]["inputs"]["ckpt_name"]=json!("../bad.safetensors");
        assert!(validate(&graph,&inventory()).is_err());
        graph["1"]["inputs"]["ckpt_name"]=json!("evil.ckpt");
        assert!(validate(&graph,&inventory()).is_err());
        graph["1"]["inputs"]["ckpt_name"]=json!("missing.safetensors");
        assert!(validate(&graph,&inventory()).is_err());
        let mut graph=fixture();graph["5"]["inputs"]["latent_image"]=json!(["5",0]);
        assert!(validate(&graph,&inventory()).is_err());
        let mut graph=fixture();graph["6"]["inputs"]["vae"]=json!(["1",0]);
        assert!(validate(&graph,&inventory()).is_err());
        let mut graph=fixture();graph["4"]["inputs"]["width"]=json!(1536);graph["4"]["inputs"]["height"]=json!(1536);graph["4"]["inputs"]["batch_size"]=json!(5);
        assert!(validate(&graph,&inventory()).is_err());
        let mut graph=fixture();graph["5"]["inputs"]["steps"]=json!(1000);
        assert!(validate(&graph,&inventory()).is_err());
    }
}
