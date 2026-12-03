//! Client-owned execution topology and project policy. The legacy Compute
//! transport is one adapter, not the identity or authority of the hub.
use std::collections::BTreeMap;
use serde_json::{Value,json};
use super::{connection, projects};

pub(super) fn nodes(view: &connection::View, ready: bool) -> Value {
    match (&view.node_id,view.endpoint) {
        (Some(id),Some(endpoint)) => json!([{
            "id":id,"kind":"computer","name":"Lyra Compute · 1","endpoint":endpoint,
            "execution_enabled":true,"slot":0,
            "status":if ready && !view.busy && !view.failed_cleanup {"ready"} else {"offline"},
            "providers":["ollama","rustingstrata"],"workspace_mode":"paired",
            "parallel":{"ollama_max_tasks":1,"ollama_max_models":1,"rustingstrata_max_tasks":1,"requires_resource_admission":true}
        }]),
        _ => json!([])
    }
}

pub(super) fn append_additional(nodes: &mut Value, slot: usize, view: &connection::View, ready: bool,granted:bool) {
    let mut extra = self::nodes(view,ready);
    if let Some(row) = extra.as_array_mut().and_then(|rows| rows.first_mut()) {
        row["slot"] = json!(slot);
        row["name"] = json!(format!("Lyra Compute · {}",slot+1));
        row["execution_enabled"] = json!(granted&&ready&&!view.busy&&!view.failed_cleanup);
        row["inspection_available"] = json!(ready && !view.busy && !view.failed_cleanup);
        row["workspace_mode"] = json!(if granted{"paired"}else{"inspection_only"});
        if !granted{row["parallel"] = json!({"ollama_max_tasks":0,"ollama_max_models":0,"rustingstrata_max_tasks":0,"requires_resource_admission":true});}
        if let Some(rows) = nodes.as_array_mut() { rows.push(row.clone()); }
    }
}

// Only existing task inspection/recovery tools support an explicitly scoped
// host. New graphs must still go through the durable Client queue.
pub(super) fn node_task_tool(name:&str)->bool{
    matches!(name,"get_project_tasks"|"await_project_tasks"|"retry_project_task"|"cancel_project_task")
}

pub(super) fn task_scope(message:&Value)->Result<Option<(String,String)>,String>{
    if message["method"]!="tools/call"||!message["params"]["name"].as_str().is_some_and(node_task_tool){return Ok(None)}
    let args=&message["params"]["arguments"];
    if args.get("node_id").is_none()&&args.get("client_project_id").is_none(){return Ok(None)}
    if args.get("project_id").is_some(){return Err("Use either the legacy numeric project_id or the explicit node_id and client_project_id pair, not both".into())}
    let node=args["node_id"].as_str().filter(|id|!id.is_empty()).ok_or("Explicit task routing requires node_id")?;
    let project=args["client_project_id"].as_str().filter(|id|!id.is_empty()).ok_or("Explicit task routing requires client_project_id")?;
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
    schema["properties"]["node_id"]=json!({"type":"string","description":"Exact certificate-pinned Client execution node ID; required together with client_project_id for explicit routing."});
    schema["properties"]["client_project_id"]=json!({"type":"string","description":"Stable Client project ID authorized and synchronized on that node. Do not combine with numeric project_id."});
    if let Some(required)=schema["required"].as_array_mut(){required.retain(|v|v!="project_id");}
    schema["oneOf"]=json!([
        {"required":["project_id"],"not":{"anyOf":[{"required":["node_id"]},{"required":["client_project_id"]}]}},
        {"required":["node_id","client_project_id"],"not":{"required":["project_id"]}}
    ]);
    if let Some(description)=tool["description"].as_str(){
        tool["description"]=json!(format!("{description} In Lyra Client, use node_id and client_project_id together to inspect or recover an existing task on its original node. Numeric task/group IDs remain local to that node. Legacy project_id alone targets the primary PC."));
    }
}

// Rewrite only explicitly addressed queued assignments. The host still uses
// the legacy compute ID internally; no other node may silently run here.
pub(super) fn route_compute(message: &mut Value, node_id: Option<&str>) -> Result<(),String> {
    if message["method"] != "tools/call" { return Ok(()); }
    let name = message["params"]["name"].as_str().unwrap_or("");
    if name == "inspect" {
        if let Some(args) = message["params"]["arguments"].as_object_mut() {
            if let Some(id) = args.remove("node_id") {
                if id.as_str().is_none_or(|id| Some(id) != node_id) {
                    return Err("Execution node unavailable; refresh list_execution_nodes".into());
                }
            }
        }
        return Ok(());
    }
    let batch = match name {
        "enqueue_project_tasks" => &mut message["params"]["arguments"],
        "enqueue_and_wait" => &mut message["params"]["arguments"]["batch"],
        _ => return Ok(())
    };
    if let Some(tasks) = batch["tasks"].as_array_mut() {
        for task in tasks {
            if let Some(id) = task.get("node_id").filter(|id| !id.is_null()) {
                let id = id.as_str().ok_or("Invalid execution node ID")?;
                if node_id.is_none() || (Some(id) != node_id && id != "compute") {
                    return Err("Execution node unavailable; refresh list_projects".into());
                }
                task["node_id"] = json!("compute");
            }
        }
    }
    Ok(())
}

fn project_key(synced: &BTreeMap<String,u64>, remote: &Value) -> Option<String> {
    let id = remote["id"].as_u64()?;
    synced.iter().find(|(_,value)| **value == id).map(|(key,_)| key.clone())
}

// Old host policies are only used as a one-time migration source. A remote
// numeric project ID is never an identity on the client.
pub(super) fn import_legacy(store: &projects::Live, node_id: &str, synced: &BTreeMap<String,u64>, remote: &Value) -> std::io::Result<()> {
    let legacy = remote["projects"].as_array().into_iter().flatten().filter_map(|project| {
        Some((project_key(synced,project)?, project["node_duties"]["compute"].as_str()?.to_owned()))
    }).collect();
    store.import_node_duties(node_id,&legacy)
}

pub(super) fn catalog(local: &Value, nodes: &Value, synced: &BTreeMap<String,u64>, remote: Option<&Value>) -> Value {
    let rows = local.as_array().into_iter().flatten().filter(|p| p["enabled"] == true && p["issue"].is_null()).map(|project| {
        let key = project["id"].as_str().unwrap_or_default();
        let remote_id = synced.get(key);
        let matched = remote_id.and_then(|id| remote?.get("projects")?.as_array()?.iter().find(|p| p["id"].as_u64()==Some(*id)));
        let mut row = matched.cloned().unwrap_or_else(|| json!({"id":null,"sessions":[],"archived":false}));
        row["client_project_id"] = json!(key);
        row["name"] = project["name"].clone();
        row["node_duties"] = project["node_duties"].clone();
        row["parallel_allowed"] = json!(project["parallel_allowed"]==true);
        row["status"] = json!(if matched.is_some() {"ready"} else {"registered"});
        if let Some(sessions) = row["sessions"].as_array_mut() {
            if let Some(node) = nodes.as_array().and_then(|a| a.iter().find(|n| n["slot"] == 0)).and_then(|n| n["id"].as_str()) {
                for session in sessions {
                    if session["job"]["node_id"] == "compute" { session["job"]["node_id"] = json!(node); }
                }
            }
        }
        row
    }).collect::<Vec<_>>();
    json!({"projects":rows,"execution_nodes":nodes,"authority":"client"})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_projects_have_no_guessed_compute_ids() {
        let local=json!([{"id":"a","name":"A","enabled":true,"node_duties":{"pc:old":"review"}},{"id":"b","enabled":false}]);
        let result=catalog(&local,&json!([]),&BTreeMap::new(),None);
        assert_eq!(result["projects"].as_array().unwrap().len(),1);
        assert!(result["projects"][0]["id"].is_null());
        assert_eq!(result["projects"][0]["client_project_id"],"a");
    }
    #[test]
    fn merge_uses_manifest_mapping_and_client_policy() {
        let local=json!([{"id":"a","name":"A","enabled":true,"node_duties":{"pc:one":"client"}}]);
        let remote=json!({"projects":[{"id":7,"name":"Other","node_duties":{"compute":"old"},"sessions":[]},{"id":9,"name":"Unauthorized","sessions":[]}]});
        let result=catalog(&local,&json!([{"id":"pc:one"}]),&BTreeMap::from([("a".into(),7)]),Some(&remote));
        assert_eq!(result["projects"][0]["id"],7);
        assert_eq!(result["projects"][0]["node_duties"]["pc:one"],"client");
        assert_eq!(result["projects"].as_array().unwrap().len(),1);
    }
    #[test]
    fn additional_nodes_advertise_inspection_not_execution() {
        let view=connection::View { node_id:Some("pc:two".into()), endpoint:Some("192.168.1.11:8788".parse().unwrap()), ..Default::default() };
        let mut rows=json!([]);
        append_additional(&mut rows,1,&view,true,false);
        assert_eq!(rows[0]["status"],"ready");
        assert_eq!(rows[0]["execution_enabled"],false);
        assert_eq!(rows[0]["parallel"]["ollama_max_tasks"],0);
    }
    #[test]
    fn inspect_targets_node_without_modifying_local_routing_options() {
        let mut request=json!({"method":"tools/call","params":{"name":"inspect","arguments":{"node_id":"pc:one","model":"rustingstrata::test","details":true}}});
        assert!(route_compute(&mut request.clone(),Some("pc:two")).is_err());
        assert!(route_compute(&mut request,Some("pc:one")).is_ok());
        assert_eq!(request["params"]["arguments"],json!({"model":"rustingstrata::test","details":true}));
    }
    #[test]
    fn hub_task_scope_uses_only_selected_node_project_mapping(){
        let mut request=json!({"method":"tools/call","params":{"name":"retry_project_task","arguments":{"node_id":"pc:two","client_project_id":"local","project_session_id":19,"prompt":"remaining work"}}});
        assert_eq!(task_scope(&request).unwrap(),Some(("pc:two".into(),"local".into())));
        assert!(map_task_scope(&mut request.clone(),"local",&BTreeMap::new()).is_err());
        let mut ambiguous=request.clone();ambiguous["params"]["arguments"]["project_id"]=json!(7);
        assert!(task_scope(&ambiguous).is_err());
        let mut missing=request.clone();missing["params"]["arguments"].as_object_mut().unwrap().remove("node_id");
        assert!(task_scope(&missing).is_err());
        assert_eq!(map_task_scope(&mut request,"local",&BTreeMap::from([("local".into(),42)])).unwrap(),42);
        assert_eq!(request["params"]["arguments"],json!({"project_id":42,"project_session_id":19,"prompt":"remaining work"}));
        assert_eq!(task_scope(&request).unwrap(),None);
    }
    #[test]
    fn hub_task_schema_preserves_await_selector_and_retry_requirements(){
        let mut tool=json!({"name":"await_project_tasks","description":"Wait","inputSchema":{"properties":{"project_id":{"type":"integer"}},"required":["project_id"],"anyOf":[{"required":["task_ids"]},{"required":["group_id"]}]}});
        advertise_task_scope(&mut tool);
        assert_eq!(tool["inputSchema"]["required"],json!([]));
        assert_eq!(tool["inputSchema"]["anyOf"],json!([{"required":["task_ids"]},{"required":["group_id"]}]));
        assert_eq!(tool["inputSchema"]["oneOf"][1]["required"],json!(["node_id","client_project_id"]));
        let mut retry=json!({"name":"retry_project_task","inputSchema":{"required":["project_id","project_session_id","prompt"]}});
        advertise_task_scope(&mut retry);
        assert_eq!(retry["inputSchema"]["required"],json!(["project_session_id","prompt"]));
        let mut enqueue=json!({"name":"enqueue_project_tasks","inputSchema":{}});
        let before=enqueue.clone();advertise_task_scope(&mut enqueue);assert_eq!(enqueue,before);
    }
    #[test]
    fn reject_other_node_instead_of_dispatching_to_pc() {
        let mut request=json!({"method":"tools/call","params":{"name":"enqueue_and_wait","arguments":{"batch":{"tasks":[{"node_id":"pc:two"}]}}}});
        assert!(route_compute(&mut request,Some("pc:one")).is_err());
        assert!(route_compute(&mut request,Some("pc:two")).is_ok());
        assert_eq!(request["params"]["arguments"]["batch"]["tasks"][0]["node_id"],"compute");
    }
}
