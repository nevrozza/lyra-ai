//! Client-owned execution topology and project policy.
use std::collections::BTreeMap;
use serde_json::{Value,json};
use super::connection;

pub(super) fn append_node(nodes:&mut Value,slot:usize,view:&connection::View,ready:bool,granted:bool){
    let (Some(id),Some(endpoint))=(&view.node_id,view.endpoint) else{return};
    let online=ready&&!view.busy&&!view.failed_cleanup;
    nodes.as_array_mut().expect("node catalog").push(json!({
        "id":id,"kind":"computer","name":format!("Lyra Compute · {}",slot+1),"endpoint":endpoint,"slot":slot,
        "execution_enabled":granted&&online,"inspection_available":online,
        "status":if online{"ready"}else{"offline"},"providers":["ollama","rustingstrata"],
        "workspace_mode":if granted{"paired"}else{"inspection_only"},
        "parallel":{"ollama_max_tasks":if granted{1}else{0},"ollama_max_models":if granted{1}else{0},"rustingstrata_max_tasks":if granted{1}else{0},"requires_resource_admission":true}
    }));
}

fn node_task_tool(name:&str)->bool{
    matches!(name,"get_project_tasks"|"await_project_tasks"|"retry_project_task"|"cancel_project_task")
}
pub(super) fn forwarded_tool(name:&str)->bool{name=="inspect"||node_task_tool(name)}

pub(super) fn task_scope(message:&Value)->Result<Option<(String,String)>,String>{
    if message["method"]!="tools/call"||!message["params"]["name"].as_str().is_some_and(node_task_tool){return Ok(None)}
    let args=&message["params"]["arguments"];
    if args.get("project_id").is_some(){return Err("Use stable client_project_id and node_id, not a numeric project_id".into())}
    let node=args["node_id"].as_str().filter(|id|!id.is_empty()).ok_or("Task routing requires node_id")?;
    let project=args["client_project_id"].as_str().filter(|id|!id.is_empty()).ok_or("Task routing requires client_project_id")?;
    Ok(Some((node.to_owned(),project.to_owned())))
}

pub(super) fn map_task_scope(message:&mut Value,project:&str,synced:&BTreeMap<String,u64>)->Result<u64,String>{
    let remote=synced.get(project).copied().filter(|id|*id!=0).ok_or("Project is not synchronized on the selected node")?;
    let args=message["params"]["arguments"].as_object_mut().ok_or("Invalid task arguments")?;
    args.remove("node_id");args.remove("client_project_id");args.insert("project_id".into(),json!(remote));
    Ok(remote)
}

pub(super) fn advertise_task_scope(tool:&mut Value){
    if !tool["name"].as_str().is_some_and(node_task_tool){return}
    let schema=&mut tool["inputSchema"];
    if let Some(properties)=schema["properties"].as_object_mut(){properties.remove("project_id");}
    schema["properties"]["node_id"]=json!({"type":"string","description":"Exact certificate-pinned Client execution node ID."});
    schema["properties"]["client_project_id"]=json!({"type":"string","description":"Stable Client project ID authorized and synchronized on that node."});
    if !schema["required"].is_array(){schema["required"]=json!([]);}
    let required=schema["required"].as_array_mut().expect("required array");
    required.retain(|v|v!="project_id");
    required.extend([json!("node_id"),json!("client_project_id")]);
    if let Some(description)=tool["description"].as_str(){
        tool["description"]=json!(format!("{description} Use the exact original node_id and client_project_id. Numeric task/group IDs remain local to that node."));
    }
}

pub(super) fn route_compute(message:&mut Value,node_id:Option<&str>)->Result<(),String>{
    if message["params"]["name"]=="inspect"{
        let args=message["params"]["arguments"].as_object_mut().ok_or("Invalid inspection arguments")?;
        let id=args.remove("node_id").ok_or("Explicit node_id is required")?;
        if id.as_str().is_none_or(|id|Some(id)!=node_id){return Err("Execution node unavailable; refresh list_execution_nodes".into())}
    }
    Ok(())
}

pub(super) fn catalog(local:&Value,nodes:&Value)->Value{
    let rows=local.as_array().into_iter().flatten().map(|project|{
        let key=project["id"].as_str().unwrap_or_default();
        let approved=project["enabled"]==true&&project["issue"].is_null();
        let eligible=nodes.as_array().into_iter().flatten().filter(|n|approved&&n["execution_enabled"]==true&&n["project_ids"].as_array().is_some_and(|ids|ids.iter().any(|id|id==key))).filter_map(|n|n["id"].as_str()).collect::<Vec<_>>();
        json!({"client_project_id":key,"name":project["name"],"enabled":project["enabled"],"issue":project["issue"],
            "node_duties":project["node_duties"],"parallel_allowed":project["parallel_allowed"]==true,
            "status":if !approved{"unavailable"}else if eligible.is_empty(){"registered"}else{"ready"},"eligible_node_ids":eligible})
    }).collect::<Vec<_>>();
    json!({"projects":rows,"execution_nodes":nodes,"authority":"client"})
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hub_catalog_is_local_and_independent_of_node_order(){
        let local=json!([{"id":"a","name":"A","enabled":true,"node_duties":{"pc:b":"review"}},{"id":"b","enabled":false}]);
        let offline=catalog(&local,&json!([]));
        assert_eq!(offline["projects"].as_array().unwrap().len(),2);
        assert!(offline["projects"][0].get("id").is_none());
        assert_eq!(offline["projects"][0]["status"],"registered");
        let nodes=json!([{"id":"pc:b","slot":4,"execution_enabled":true,"project_ids":["a","b"]}]);
        let online=catalog(&local,&nodes);
        assert_eq!(online["projects"][0]["eligible_node_ids"],json!(["pc:b"]));
        assert_eq!(online["projects"][0]["node_duties"]["pc:b"],"review");
        assert_eq!(online["projects"][1]["eligible_node_ids"],json!([]));
    }
    #[test]fn hub_no_default_or_unscoped_execution(){
        assert!(!forwarded_tool("run_pi"));assert!(!forwarded_tool("enqueue_project_tasks"));assert!(forwarded_tool("inspect"));
        let mut request=json!({"method":"tools/call","params":{"name":"retry_project_task","arguments":{"node_id":"pc:two","client_project_id":"local","project_session_id":19,"prompt":"remaining"}}});
        assert_eq!(task_scope(&request).unwrap(),Some(("pc:two".into(),"local".into())));
        let mut missing=request.clone();missing["params"]["arguments"].as_object_mut().unwrap().remove("node_id");assert!(task_scope(&missing).is_err());
        let mut numeric=request.clone();numeric["params"]["arguments"]["project_id"]=json!(7);assert!(task_scope(&numeric).is_err());
        assert!(map_task_scope(&mut request.clone(),"local",&BTreeMap::new()).is_err());
        assert_eq!(map_task_scope(&mut request,"local",&BTreeMap::from([("local".into(),42)])).unwrap(),42);
        assert_eq!(request["params"]["arguments"]["project_id"],42);
    }
    #[test]fn hub_schema_requires_exact_scope(){
        let mut tool=json!({"name":"await_project_tasks","inputSchema":{"properties":{"project_id":{"type":"integer"}},"required":["project_id"],"anyOf":[{"required":["task_ids"]},{"required":["group_id"]}]}});
        advertise_task_scope(&mut tool);
        assert_eq!(tool["inputSchema"]["required"],json!(["node_id","client_project_id"]));
        assert!(tool["inputSchema"]["properties"].get("project_id").is_none());
        assert_eq!(tool["inputSchema"]["anyOf"],json!([{"required":["task_ids"]},{"required":["group_id"]}]));
        let mut request=json!({"params":{"name":"inspect","arguments":{"node_id":"pc:b","model":"test"}}});
        assert!(route_compute(&mut request.clone(),Some("pc:a")).is_err());
        assert!(route_compute(&mut request,Some("pc:b")).is_ok());
        assert_eq!(request["params"]["arguments"],json!({"model":"test"}));
    }
    #[test]fn hub_all_slots_use_same_node_capabilities(){
        let view=connection::View{node_id:Some("pc:test".into()),endpoint:Some("127.0.0.1:8788".parse().unwrap()),..Default::default()};
        let mut nodes=json!([]);append_node(&mut nodes,0,&view,true,false);append_node(&mut nodes,7,&view,true,false);
        assert_eq!(nodes[0]["execution_enabled"],false);assert_eq!(nodes[1]["execution_enabled"],false);
        assert_eq!(nodes[0]["parallel"],nodes[1]["parallel"]);
    }
}
