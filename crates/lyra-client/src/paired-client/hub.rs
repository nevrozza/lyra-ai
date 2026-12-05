//! Client-owned execution topology and project policy.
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

pub(super) fn forwarded_tool(name:&str)->bool{name=="inspect"}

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
        json!({"client_project_id":key,"name":project["name"],"enabled":project["enabled"],"archived":project["enabled"]==false,"issue":project["issue"],
            "node_duties":project["node_duties"],"terminal_mode":project["terminal_mode"],"terminal_root_approved":project["terminal_root_approved"],"terminal_long_commands":project["terminal_long_commands"],"terminal_isolated_network":project["terminal_isolated_network"],"terminal_publish_address":project["terminal_publish_address"],"terminal_internet":project["terminal_internet"],"terminal_lan":project["terminal_lan"],"additional_roots":project["additional_roots"],"file_write":project["file_write"],"file_delete":project["file_delete"],"parallel_allowed":project["parallel_allowed"]==true,
            "orchestration_strategy":project["orchestration_strategy"].as_str().unwrap_or("balanced"),
            "status":if project["enabled"]==false{"archived"}else if !approved{"unavailable"}else if eligible.is_empty(){"registered"}else{"ready"},"eligible_node_ids":eligible})
    }).collect::<Vec<_>>();
    json!({"projects":rows,"execution_nodes":nodes,"authority":"client"})
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hub_catalog_is_local_and_independent_of_node_order(){
        let local=json!([{"id":"a","name":"A","enabled":true,"node_duties":{"pc:b":"review"},"orchestration_strategy":"local_first"},{"id":"b","enabled":false}]);
        let offline=catalog(&local,&json!([]));
        assert_eq!(offline["projects"].as_array().unwrap().len(),2);
        assert!(offline["projects"][0].get("id").is_none());
        assert_eq!(offline["projects"][0]["status"],"registered");
        let nodes=json!([{"id":"pc:b","slot":4,"execution_enabled":true,"project_ids":["a","b"]}]);
        let online=catalog(&local,&nodes);
        assert_eq!(online["projects"][0]["eligible_node_ids"],json!(["pc:b"]));
        assert_eq!(online["projects"][0]["node_duties"]["pc:b"],"review");
        assert_eq!(online["projects"][0]["orchestration_strategy"],"local_first");
        assert_eq!(online["projects"][1]["orchestration_strategy"],"balanced");
        assert_eq!(online["projects"][1]["eligible_node_ids"],json!([]));
    }
    #[test]fn hub_no_default_or_unscoped_execution(){
        assert!(!forwarded_tool("run_pi"));assert!(!forwarded_tool("enqueue_project_tasks"));assert!(!forwarded_tool("retry_project_task"));assert!(!forwarded_tool("await_project_tasks"));assert!(forwarded_tool("inspect"));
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
