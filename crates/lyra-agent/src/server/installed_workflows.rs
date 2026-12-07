//! Opt-in autonomy over installed ComfyUI code, not a sandbox. The owner
//! trusts the installed custom nodes once, not every graph. Inputs and
//! outputs are checked against live object_info before dispatch.
use std::collections::{BTreeMap,BTreeSet};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use lyra_protocol::client_link::{INSTALLED_GRAPH_POLICY,ReferenceFormat,graph_asset_sources};
use super::OutputSpec;

fn token(s:&str)->bool{!s.is_empty()&&s.len()<=128&&s.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'))}
fn name(s:&str)->bool{!s.is_empty()&&s.len()<=256&&!s.chars().any(char::is_control)}
fn digest(v:&Value)->Result<String,String>{
    Ok(ring::digest::digest(&ring::digest::SHA256,&serde_json::to_vec(v).map_err(|e|e.to_string())?).as_ref().iter().map(|b|format!("{b:02x}")).collect())
}
fn visible_node(def:&Value)->bool{def.is_object()&&def["api_node"]!=true}
fn choice_values(spec:&Value)->Option<&Vec<Value>>{
    spec.get(0).and_then(Value::as_array).or_else(||if spec[0]=="COMBO"{spec[1]["options"].as_array()}else{None})
}
fn safe_choice(v:&Value)->bool{
    v.is_boolean()||v.is_number()||v.as_str().is_some_and(|s|s.len()<=512&&!s.chars().any(char::is_control)&&!s.starts_with(['/','\\'])&&!s.contains("://")&&!s.contains(':')&&!s.split(['/','\\']).any(|p|p==".."))
}
fn type_name(spec:&Value)->Option<&str>{
    if choice_values(spec).is_some(){Some("COMBO")}else{spec.get(0)?.as_str()}
}
fn dynamic_combo(spec:&Value)->bool{
    matches!(spec.get(0).and_then(Value::as_str),Some("COMFY_DYNAMICCOMBO_V3"|"DYNAMIC_COMBO"))
}
fn selected_option<'a>(spec:&'a Value,value:&Value)->Option<&'a Value>{
    if !value.is_string()||!safe_choice(value){return None}
    spec[1]["options"].as_array()?.iter().find(|o|o["key"]==*value)
}
fn expanded_inputs<'a>(schema:&'a Value,inputs:&serde_json::Map<String,Value>,prefix:&str,depth:usize,out:&mut BTreeMap<String,(&'a Value,bool)>)->Result<(),String>{
    if depth>8{return Err("Dynamic input nesting exceeds limit".into())}
    for section in ["required","optional"]{
        if let Some(fields)=schema[section].as_object(){
            for (field,spec) in fields{
                let key=format!("{prefix}{field}");
                if !name(&key)||out.len()>=128||out.insert(key.clone(),(spec,section=="required")).is_some(){
                    return Err("Invalid or duplicate dynamic input schema".into())
                }
                if dynamic_combo(spec){
                    if let Some(value)=inputs.get(&key){
                        let option=selected_option(spec,value).ok_or_else(||format!("Invalid dynamic option: {key}"))?;
                        expanded_inputs(&option["inputs"],inputs,&format!("{key}."),depth+1,out)?;
                    }
                }
            }
        }
    }
    Ok(())
}
fn sanitized_spec(spec:&Value)->Option<Value>{sanitized_spec_at(spec,0)}
fn sanitized_spec_at(spec:&Value,depth:usize)->Option<Value>{
    if depth>8{return None}
    if dynamic_combo(spec){
        let raw=spec[1]["options"].as_array()?;
        if raw.is_empty()||raw.len()>128{return None}
        let mut options=Vec::new();
        for option in raw{
            if !option["key"].is_string()||!safe_choice(&option["key"]){continue}
            let mut input=serde_json::Map::new();
            for section in ["required","optional"]{
                let mut fields=serde_json::Map::new();
                if let Some(source)=option["inputs"][section].as_object(){
                    if source.len()>128{return None}
                    for (field,spec) in source{
                        if !name(field){return None}
                        fields.insert(field.clone(),sanitized_spec_at(spec,depth+1)?);
                    }
                }
                input.insert(section.into(),Value::Object(fields));
            }
            options.push(json!({"key":option["key"],"inputs":input}));
        }
        if options.is_empty(){return None}
        return Some(json!([spec[0],{"options":options}]))
    }
    let ty=type_name(spec).filter(|s|name(s))?;
    let mut options=serde_json::Map::new();
    for key in ["min","max","step","default","multiline"]{
        if spec[1][key].is_number()||spec[1][key].is_boolean(){options.insert(key.into(),spec[1][key].clone());}
    }
    // The upload flag is a capability, not a path or an executable handler.
    if spec[1]["file_upload"]==true{options.insert("file_upload".into(),json!(true));}
    if ty=="COLOR"&&color_literal(&spec[1]["default"]){options.insert("default".into(),spec[1]["default"].clone());}
    let kind=if let Some(values)=choice_values(spec){json!(values.iter().filter(|v|safe_choice(v)).collect::<Vec<_>>())}else{json!(ty)};
    Some(json!([kind,options]))
}
/// Keep descriptions, Python module paths, hidden inputs, arbitrary defaults
/// and other provider metadata off the paired link. Choice lists are the
/// actual installed model/component identifiers advertised by ComfyUI.
pub(in super::super) fn inventory(raw:&Value)->Result<Value,String>{
    let nodes=raw.as_object().ok_or("Missing ComfyUI node inventory")?;
    let mut result=serde_json::Map::new();
    for (class,def) in nodes{
        if !name(class)||!visible_node(def){continue}
        let Some(outputs)=def["output"].as_array() else{continue};
        if outputs.len()>128||outputs.iter().any(|v|v.as_str().is_none_or(|s|!name(s))){continue}
        let mut inputs=serde_json::Map::new();
        let mut supported=true;
        for section in ["required","optional"]{
            let mut fields=serde_json::Map::new();
            if let Some(raw_fields)=def["input"][section].as_object(){
                if raw_fields.len()>128{supported=false;break}
                for (field,spec) in raw_fields{
                    if let Some(spec)=sanitized_spec(spec).filter(|_|name(field)){fields.insert(field.clone(),spec);}
                    else if section=="required"{supported=false;break}
                }
            }
            inputs.insert(section.into(),Value::Object(fields));
        }
        if supported{
            let mut item=json!({"input":inputs,"output":outputs,"output_node":def["output_node"]==true});
            // IMAGE and a list of IMAGE values have the same socket type in
            // ComfyUI. Expose execution semantics separately so the planner
            // does not mistake a mapped list for a tensor batch.
            if let Some(flags)=def["output_is_list"].as_array().filter(|a|a.len()==outputs.len()&&a.iter().all(Value::is_boolean)){
                item["output_is_list"]=json!(flags);
            }
            if let Some(flag)=def["input_is_list"].as_bool(){item["input_is_list"]=json!(flag);}
            result.insert(class.clone(),item);
        }
    }
    let result=Value::Object(result);
    if serde_json::to_vec(&result).map_err(|e|e.to_string())?.len()>4*1024*1024{return Err("Installed node inventory exceeds 4 MiB; reduce installed node set".into())}
    Ok(result)
}

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Output{
    node:String,
    #[serde(default="auto_key")] history_key:String,
    extension:String,
    media_type:String,
}
fn auto_key()->String{"*".into()}
pub(in super::super) struct Checked{
    pub(in super::super) graph:Value,
    pub(in super::super) revision:String,
    pub(in super::super) outputs:Vec<OutputSpec>,
    pub(in super::super) assets:BTreeMap<String,ReferenceFormat>,
}
fn asset_id(v:&Value)->Option<&str>{
    let obj=v.as_object()?;
    if obj.len()!=1{return None}
    obj.get("lyra_asset")?.as_str()
}
fn asset_list(v:&Value)->Option<&Vec<Value>>{
    let obj=v.as_object()?;
    if obj.len()!=1{return None}
    obj.get("lyra_asset_list")?.as_array()
}
fn bounded_number(spec:&Value,n:f64)->bool{
    n.is_finite()&&spec[1]["min"].as_f64().is_none_or(|min|n>=min)&&spec[1]["max"].as_f64().is_none_or(|max|n<=max)
}
fn color_literal(v:&Value)->bool{
    v.as_str().is_some_and(|s|s.len()==7&&s.starts_with('#')&&s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit))
}
fn literal(spec:&Value,v:&Value)->bool{
    if dynamic_combo(spec){return selected_option(spec,v).is_some()}
    if let Some(values)=choice_values(spec){return safe_choice(v)&&values.contains(v)}
    match type_name(spec){
        Some("STRING")=>v.as_str().is_some_and(|s|s.len()<=32768&&!s.contains('\0')),
        Some("INT")=>v.as_i64().is_some_and(|n|n.unsigned_abs()<=9_007_199_254_740_991&&bounded_number(spec,n as f64)),
        Some("FLOAT")=>v.as_f64().is_some_and(|n|bounded_number(spec,n)),
        Some("BOOLEAN")=>v.is_boolean(),
        Some("COLOR")=>color_literal(v),
        // Headless advanced 3D widgets accept an empty viewport state. Do not
        // accept arbitrary paths, camera payloads or frontend render files.
        Some("LOAD_3D")=>v.as_object().is_some_and(|state|state.is_empty()),
        _=>false,
    }
}
fn compatible(expected:&str,actual:&str)->bool{
    expected=="*"||actual=="*"||expected.split(',').any(|a|actual.split(',').any(|b|a.trim()==b.trim()))
}
pub(in super::super) fn validate(graph:&Value,raw:&Value)->Result<Checked,String>{
    if graph.as_object().is_none_or(|m|m.keys().any(|k|!matches!(k.as_str(),"policy"|"nodes"|"outputs"|"assets"|"normalizations")))||graph["policy"]!=INSTALLED_GRAPH_POLICY{
        return Err("Expected installed_nodes_v1 graph envelope".into())
    }
    let nodes=graph["nodes"].as_object().filter(|n|!n.is_empty()&&n.len()<=128).ok_or("Invalid installed graph node count")?;
    if serde_json::to_vec(graph).map_err(|e|e.to_string())?.len()>256*1024{return Err("Installed graph too large".into())}
    let sources=graph_asset_sources(graph)?;
    lyra_protocol::client_link::graph_asset_normalizations(graph)?;
    let assets=sources.iter().map(|(id,source)|(id.clone(),source.format().clone())).collect::<BTreeMap<_,_>>();
    let requested:Vec<Output>=serde_json::from_value(graph["outputs"].clone()).map_err(|_|"Invalid installed graph output declarations")?;
    if requested.is_empty()||requested.len()>32{return Err("Declare one to 32 saved outputs".into())}
    let mut normalized=graph.clone();
    let mut edges=BTreeMap::<&str,Vec<&str>>::new();
    let mut sinks=BTreeSet::new();
    let mut used_assets=BTreeSet::new();
    for (id,node) in nodes{
        if !token(id)||node.as_object().is_none_or(|m|m.keys().any(|k|!matches!(k.as_str(),"class_type"|"inputs"|"_meta"))){return Err("Invalid installed graph node".into())}
        let class=node["class_type"].as_str().ok_or("Missing class type")?;
        let def=raw.get(class).filter(|d|visible_node(d)).ok_or_else(||format!("Installed node unavailable: {class}"))?;
        let inputs=node["inputs"].as_object().filter(|m|m.len()<=128).ok_or("Missing or excessive node inputs")?;
        let mut expanded=BTreeMap::new();
        expanded_inputs(&def["input"],inputs,"",0,&mut expanded)?;
        if let Some((field,_))=expanded.iter().find(|(field,(_,required))|*required&&!inputs.contains_key(*field)){
            return Err(format!("Missing required input: {class}.{field}"))
        }
        let mut deps=Vec::new();
        for (field,value) in inputs{
            let (spec,_)=expanded.get(field).copied().ok_or_else(||format!("Unknown input: {class}.{field}"))?;
            let ty=type_name(spec).ok_or("Unknown input type")?;
            let ok=if let Some(id)=asset_id(value){
                if !matches!(ty,"STRING"|"COMBO")||!assets.contains_key(id){return Err(format!("Invalid or undeclared staged asset input: {class}.{field} ({ty}); use a filename loader, not a typed mesh socket"))}
                used_assets.insert(id);
                true
            }else if let Some(items)=asset_list(value){
                if ty!="STRING"||items.len()>lyra_protocol::client_link::GENERATION_UPLOAD_MAX_COUNT{return Err("Asset collection needs a STRING filename-list loader".into())}
                let mut unique=BTreeSet::new();
                for item in items{
                    let id=item.as_str().ok_or("Invalid collection asset identity")?;
                    if !assets.contains_key(id)||!unique.insert(id){return Err("Undeclared or duplicate collection asset".into())}
                    used_assets.insert(id);
                }
                true
            }else if let Some(pair)=value.as_array(){
                if dynamic_combo(spec){return Err(format!("Dynamic selector must be a literal option: {class}.{field}"))}
                if pair.len()!=2{return Err("Expected typed node link".into())}
                let target=pair[0].as_str().ok_or("Invalid node link")?;
                let slot=pair[1].as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("Invalid output slot")?;
                let source=nodes.get(target).and_then(|n|n["class_type"].as_str()).and_then(|c|raw.get(c)).filter(|d|visible_node(d)).ok_or("Missing link source")?;
                deps.push(target);
                source["output"].get(slot).and_then(Value::as_str).is_some_and(|actual|compatible(ty,actual))
            }else{literal(spec,value)};
            if !ok{return Err(format!("Invalid installed graph input: {class}.{field}"))}
        }
        normalized["nodes"][id].as_object_mut().unwrap().remove("_meta");
        edges.insert(id,deps);
        if def["output_node"]==true{sinks.insert(id.as_str());}
    }
    if used_assets.len()!=assets.len(){return Err("Unused graph asset declaration".into())}
    let mut outputs=Vec::new();let mut declared=BTreeSet::new();let mut slots=BTreeSet::new();
    for o in requested{
        if !sinks.contains(o.node.as_str())||!(o.history_key=="*"||token(&o.history_key))||
            !lyra_protocol::generation::artifact_format(&o.media_type,&o.extension)||
            !slots.insert((o.node.clone(),o.extension.clone())){
            return Err("Invalid or duplicate installed graph output binding".into())
        }
        declared.insert(o.node.clone());
        outputs.push(OutputSpec{media_type:o.media_type,node:Some(o.node),history_key:o.history_key,registered:None,extension:o.extension});
    }
    if declared.len()!=sinks.len(){return Err("Every output node must declare its saved result".into())}
    fn visit<'a>(id:&'a str,edges:&BTreeMap<&'a str,Vec<&'a str>>,active:&mut BTreeSet<&'a str>,done:&mut BTreeSet<&'a str>)->Result<(),String>{
        if done.contains(id){return Ok(())}
        if !active.insert(id){return Err("Installed graph contains a cycle".into())}
        for dep in edges.get(id).ok_or("Missing dependency")?{visit(dep,edges,active,done)?;}
        active.remove(id);done.insert(id);Ok(())
    }
    let mut done=BTreeSet::new();
    for sink in sinks{visit(sink,&edges,&mut BTreeSet::new(),&mut done)?;}
    if done.len()!=nodes.len(){
        let disconnected=nodes.iter().filter(|(id,_)|!done.contains(id.as_str()))
            .map(|(id,node)|format!("{} ({})",id,node["class_type"].as_str().unwrap_or("?")))
            .collect::<Vec<_>>();
        return Err(format!("Disconnected installed graph nodes: {}",disconnected.join(", ")));
    }
    let revision=digest(&normalized)?;
    Ok(Checked{graph:normalized,revision,outputs,assets})
}
impl Checked{
    pub(in super::super) fn bind(&self,formats:&BTreeMap<String,ReferenceFormat>,raw:&Value)->Result<Value,String>{
        if &self.assets!=formats{return Err("Staged references differ from validated graph".into())}
        let normalizations=lyra_protocol::client_link::graph_asset_normalizations(&self.graph)?;
        let mut nodes=self.graph["nodes"].clone();
        for node in nodes.as_object_mut().ok_or("Missing graph nodes")?.values_mut(){
            let class=node["class_type"].as_str().ok_or("Missing class type")?;
            let def=raw.get(class).filter(|d|visible_node(d)).ok_or("Missing live node schema")?;
            let inputs=node["inputs"].as_object_mut().ok_or("Missing inputs")?;
            let mut expanded=BTreeMap::new();
            expanded_inputs(&def["input"],inputs,"",0,&mut expanded)?;
            for (field,value) in inputs{
                if let Some(id)=asset_id(value){
                    let format=formats.get(id).ok_or("Missing staged reference")?;
                    let (spec,_)=expanded.get(field).copied().ok_or("Missing live input schema")?;
                    let filename=lyra_protocol::client_link::normalized_reference_name(id,format,normalizations.get(id).map(String::as_str))?;
                    // ComfyUI's 3D upload widget lists input/3d-relative assets.
                    // Select only a private staged alias actually advertised by
                    // the live node; never accept an arbitrary client path.
                    let alias=json!(format!("3d/{filename}"));
                    *value=if spec[1]["file_upload"]==true&&choice_values(spec).is_some_and(|choices|choices.contains(&alias)){
                        alias
                    }else{json!(filename)};
                }else if let Some(items)=asset_list(value){
                    let names=items.iter().map(|item|{
                        let id=item.as_str().ok_or("Invalid collection asset")?;
                        let format=formats.get(id).ok_or("Missing staged collection asset")?;
                        lyra_protocol::client_link::normalized_reference_name(id,format,normalizations.get(id).map(String::as_str))
                    }).collect::<Result<Vec<_>,String>>()?;
                    *value=json!(serde_json::to_string(&names).map_err(|e|e.to_string())?);
                }
            }
        }
        Ok(nodes)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn raw()->Value{json!({
      "CustomLoader":{"input":{"required":{"image":[["example.png"]],"strength":["FLOAT",{"min":0,"max":1}]}},"output":["IMAGE"],"output_node":false},
      "CustomMesh":{"input":{"required":{"pixels":["IMAGE"],"model":[["installed","other","/private/model"]]}},"output":["MESH"],"output_node":false,"python_module":"/private/secret"},
      "CustomExport":{"input":{"required":{"mesh":["MESH"],"prefix":["STRING",{"default":"/private"}]}},"output":[],"output_node":true},
      "ExternalApi":{"api_node":true,"input":{"required":{}},"output":[],"output_node":true}
    })}
    fn graph()->Value{
        let id="a".repeat(64);
        json!({"policy":INSTALLED_GRAPH_POLICY,"assets":{(id.clone()):{"chat_id":"b".repeat(32),"job_id":"c".repeat(32),"format":{"media_type":"image/png","extension":"png"}}},
          "nodes":{
           "1":{"class_type":"CustomLoader","inputs":{"image":{"lyra_asset":id},"strength":0.5}},
           "2":{"class_type":"CustomMesh","inputs":{"pixels":["1",0],"model":"installed"}},
           "3":{"class_type":"CustomExport","inputs":{"mesh":["2",0],"prefix":"Lyra"}}
          },"outputs":[{"node":"3","media_type":"model/gltf-binary","extension":"glb"}]})
    }
    #[test]fn arbitrary_installed_classes_with_staged_assets_and_glb(){
        let raw=raw();let info=inventory(&raw).unwrap();
        assert!(info.get("ExternalApi").is_none());assert!(!info.to_string().contains("/private"));
        let checked=validate(&graph(),&raw).unwrap();
        assert_eq!(checked.outputs[0].history_key,"*");
        assert_eq!(checked.outputs[0].extension,"glb");
        assert!(checked.bind(&BTreeMap::new(),&raw).is_err());
        assert_eq!(checked.bind(&checked.assets,&raw).unwrap()["1"]["inputs"]["image"],format!("{}.png","a".repeat(64)));
        assert_eq!(checked.revision,validate(&checked.graph,&info).unwrap().revision);
    }
    #[test]fn dynamic_combo_schema_selects_only_active_branch_and_preserves_safe_metadata(){
        let mut raw=raw();
        raw["CustomExport"]["input"]["required"]["mode"]=json!(["COMFY_DYNAMICCOMBO_V3",{"options":[
            {"key":"midpoint","inputs":{"required":{},"optional":{}}},
            {"key":"qem","inputs":{"required":{"weight":["FLOAT",{"min":0,"max":1}]},"optional":{"clamp":["BOOLEAN",{}]},"hidden":{"secret":"PRIVATE"}}}
        ]}]);
        let mut graph=graph();
        graph["nodes"]["3"]["inputs"]["mode"]=json!("midpoint");
        assert!(validate(&graph,&raw).is_ok());
        let info=inventory(&raw).unwrap();
        assert!(!info.to_string().contains("PRIVATE"));
        assert!(validate(&graph,&info).is_ok());
        graph["nodes"]["3"]["inputs"]["mode.weight"]=json!(0.5);
        assert!(validate(&graph,&raw).is_err());
        graph["nodes"]["3"]["inputs"]["mode"]=json!("qem");
        assert!(validate(&graph,&raw).is_ok());
        assert!(validate(&graph,&info).is_ok());
        graph["nodes"]["3"]["inputs"]["mode.weight"]=json!(2);
        assert!(validate(&graph,&raw).is_err());
        graph["nodes"]["3"]["inputs"]["mode"]=json!("unknown");
        assert!(validate(&graph,&raw).is_err());
    }
    #[test]fn collection_filenames_preserve_order_and_normalization_is_revision_bound(){
        let a="a".repeat(64);let b="b".repeat(64);
        let raw=json!({
            "ListLoader":{"input":{"required":{"files":["STRING",{}]}},"output":["IMAGE"],"output_node":false},
            "Save":{"input":{"required":{"images":["IMAGE"]}},"output":[],"output_node":true}
        });
        let mut graph=json!({"policy":INSTALLED_GRAPH_POLICY,
            "assets":{(a.clone()):{"root_id":"primary","path":"refs/a.jpg","format":{"media_type":"image/jpeg","extension":"jpg"}},
                (b.clone()):{"root_id":"primary","path":"refs/b.png","format":{"media_type":"image/png","extension":"png"}}},
            "normalizations":{(a.clone()):"image/png",(b.clone()):"image/png"},
            "nodes":{"1":{"class_type":"ListLoader","inputs":{"files":{"lyra_asset_list":[b,a]}}},
                "2":{"class_type":"Save","inputs":{"images":["1",0]}}},
            "outputs":[{"node":"2","media_type":"image/png","extension":"png"}]
        });
        let checked=validate(&graph,&raw).unwrap();
        let bound=checked.bind(&checked.assets,&raw).unwrap();
        let files:Vec<String>=serde_json::from_str(bound["1"]["inputs"]["files"].as_str().unwrap()).unwrap();
        assert_eq!(files,vec![format!("{b}.png"),format!("{a}.normalized.png")]);
        let mut final_graph=graph.clone();
        final_graph["nodes"]=bound;final_graph.as_object_mut().unwrap().remove("assets");
        final_graph.as_object_mut().unwrap().remove("normalizations");
        assert!(validate(&final_graph,&raw).is_ok());
        graph["normalizations"][&a]=json!("audio/wav");
        assert!(validate(&graph,&raw).is_err());
        graph["normalizations"][&a]=json!("image/png");
        graph["nodes"]["1"]["inputs"]["files"]=json!({"lyra_asset_list":[a,a]});
        assert!(validate(&graph,&raw).is_err());
    }
    #[test]fn headless_3d_asset_binds_only_live_private_upload_choice(){
        let id="a".repeat(64);
        let mut raw=json!({
          "MeshFileLoader":{"input":{"required":{
            "model_file":[["none"],{"file_upload":true}],
            "viewport_state":["LOAD_3D",{}],"width":["INT",{"min":1,"max":4096}],"height":["INT",{"min":1,"max":4096}]
          }},"output":["FILE_3D"],"output_node":false},
          "ParseMesh":{"input":{"required":{"model_3d":["FILE_3D"]}},"output":["MESH"],"output_node":false},
          "SaveMesh":{"input":{"required":{"mesh":["MESH"]}},"output":[],"output_node":true}
        });
        let mut graph=json!({"policy":INSTALLED_GRAPH_POLICY,
          "assets":{(id.clone()):{"chat_id":"b".repeat(32),"job_id":"c".repeat(32),"format":{"media_type":"model/gltf-binary","extension":"glb"}}},
          "nodes":{
            "1":{"class_type":"MeshFileLoader","inputs":{"model_file":{"lyra_asset":id},"viewport_state":{},"width":256,"height":256}},
            "2":{"class_type":"ParseMesh","inputs":{"model_3d":["1",0]}},
            "3":{"class_type":"SaveMesh","inputs":{"mesh":["2",0]}}
          },"outputs":[{"node":"3","media_type":"model/gltf-binary","extension":"glb"}]});
        let checked=validate(&graph,&raw).unwrap();
        let info=inventory(&raw).unwrap();
        assert_eq!(info["MeshFileLoader"]["input"]["required"]["model_file"][1]["file_upload"],true);
        assert!(validate(&graph,&info).is_ok());
        let filename=format!("{id}.glb");
        assert_eq!(checked.bind(&checked.assets,&raw).unwrap()["1"]["inputs"]["model_file"],filename);
        let alias=format!("3d/{id}.glb");
        raw["MeshFileLoader"]["input"]["required"]["model_file"][0]=json!(["none",alias]);
        let bound=checked.bind(&checked.assets,&raw).unwrap();
        assert_eq!(bound["1"]["inputs"]["model_file"],alias);
        let mut envelope=checked.graph.clone();
        envelope["nodes"]=bound;
        envelope.as_object_mut().unwrap().remove("assets");
        assert!(validate(&envelope,&raw).is_ok());
        raw["MeshFileLoader"]["input"]["required"]["model_file"][0]=json!(["none"]);
        assert!(validate(&envelope,&raw).is_err());
        graph["nodes"]["1"]["inputs"]["viewport_state"]=json!({"image":"../../private.png"});
        assert!(validate(&graph,&raw).is_err());
        graph["nodes"]["1"]["inputs"]["viewport_state"]=json!({});
        graph["nodes"]["2"]["inputs"]["model_3d"]=json!({"lyra_asset":id});
        assert!(validate(&graph,&raw).is_err());
    }
    #[test]fn color_widget_accepts_only_hex_rgb_literals(){
        let spec=json!(["COLOR",{"default":"#000000"}]);
        assert!(literal(&spec,&json!("#aB12fF")));
        for bad in [json!("red"),json!("#123"),json!("#12345678"),json!("../private"),json!({"r":1}),json!([1,0,0])]{
            assert!(!literal(&spec,&bad));
        }
        assert_eq!(sanitized_spec(&spec).unwrap()[1]["default"],"#000000");
        let raw=json!({
            "Mesh":{"input":{"required":{}},"output":["MESH"],"output_node":false},
            "Renderer":{"input":{"required":{"mesh":["MESH"],"background":spec}},"output":["IMAGE"],"output_node":false},
            "Save":{"input":{"required":{"images":["IMAGE"]}},"output":[],"output_node":true}
        });
        let mut graph=json!({"policy":INSTALLED_GRAPH_POLICY,
            "nodes":{"1":{"class_type":"Mesh","inputs":{}},"2":{"class_type":"Renderer","inputs":{"mesh":["1",0],"background":"#203040"}},"3":{"class_type":"Save","inputs":{"images":["2",0]}}},
            "outputs":[{"node":"3","media_type":"image/png","extension":"png"}]});
        assert!(validate(&graph,&raw).is_ok());
        graph["nodes"]["2"]["inputs"]["background"]=json!("not a color");
        assert!(validate(&graph,&raw).is_err());
    }
    #[test]fn inventory_preserves_list_execution_semantics(){
        let raw=json!({
            "LyraLoadImageList":{"input":{"required":{"files":["STRING",{}]}},"output":["IMAGE","MASK"],"output_is_list":[true,true],"output_node":false},
            "LyraLoadImageBatch":{"input":{"required":{"files":["STRING",{}]}},"output":["IMAGE","MASK"],"output_is_list":[false,false],"output_node":false},
            "Bad":{"input":{"required":{}},"output":["IMAGE"],"output_is_list":[true,false],"output_node":false}
        });
        let result=inventory(&raw).unwrap();
        assert_eq!(result["LyraLoadImageList"]["output_is_list"],json!([true,true]));
        assert_eq!(result["LyraLoadImageBatch"]["output_is_list"],json!([false,false]));
        assert!(result["Bad"].get("output_is_list").is_none());
    }
    #[test]fn disconnected_nodes_report_their_ids_and_classes(){
        let mut g=graph();
        g["nodes"]["99"]=g["nodes"]["1"].clone();
        let error=validate(&g,&raw()).err().expect("orphan should be rejected");
        assert!(error.contains("99 (CustomLoader)"),"{error}");
    }
    #[test]fn rejects_unknown_nodes_fields_types_and_unavailable_models(){
        for (node,input,value) in [("1","image",json!({"lyra_asset":"b".repeat(64)})),("1","strength",json!(1000)),
            ("2","model",json!("/private/model")),("2","pixels",json!(["3",0]))]{
            let mut g=graph();g["nodes"][node]["inputs"][input]=value;assert!(validate(&g,&raw()).is_err());
        }
        let mut g=graph();g["nodes"]["3"]["class_type"]=json!("ExternalApi");assert!(validate(&g,&raw()).is_err());
        let mut g=graph();g["nodes"]["2"]["inputs"]["model"]=json!("missing");assert!(validate(&g,&raw()).is_err());
        let mut g=graph();g["outputs"][0]["history_key"]=json!("../private");assert!(validate(&g,&raw()).is_err());
    }
}
