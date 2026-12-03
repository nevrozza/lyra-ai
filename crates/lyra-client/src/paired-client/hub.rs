//! Client-owned execution topology and project policy. The legacy Compute
//! transport is one adapter, not the identity or authority of the hub.
use std::collections::BTreeMap;
use serde_json::{Value,json};
use super::{connection, projects};

pub(super) fn nodes(view: &connection::View, ready: bool) -> Value {
    match (&view.node_id,view.endpoint) {
        (Some(id),Some(endpoint)) => json!([{
            "id":id,"kind":"computer","name":"Lyra Compute","endpoint":endpoint,
            "status":if ready && !view.busy && !view.failed_cleanup {"ready"} else {"offline"},
            "providers":["ollama","rustingstrata"],"workspace_mode":"paired",
            "parallel":{"ollama_max_tasks":1,"ollama_max_models":1,"rustingstrata_max_tasks":1,"requires_resource_admission":true}
        }]),
        _ => json!([])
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
        row["status"] = json!(if matched.is_some() {"ready"} else {"registered"});
        if let Some(sessions) = row["sessions"].as_array_mut() {
            if let Some(node) = nodes.as_array().and_then(|a| a.first()).and_then(|n| n["id"].as_str()) {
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
    fn inspect_targets_node_without_modifying_local_routing_options() {
        let mut request=json!({"method":"tools/call","params":{"name":"inspect","arguments":{"node_id":"pc:one","model":"rustingstrata::test","details":true}}});
        assert!(route_compute(&mut request.clone(),Some("pc:two")).is_err());
        assert!(route_compute(&mut request,Some("pc:one")).is_ok());
        assert_eq!(request["params"]["arguments"],json!({"model":"rustingstrata::test","details":true}));
    }
    #[test]
    fn reject_other_node_instead_of_dispatching_to_pc() {
        let mut request=json!({"method":"tools/call","params":{"name":"enqueue_and_wait","arguments":{"batch":{"tasks":[{"node_id":"pc:two"}]}}}});
        assert!(route_compute(&mut request,Some("pc:one")).is_err());
        assert!(route_compute(&mut request,Some("pc:two")).is_ok());
        assert_eq!(request["params"]["arguments"]["batch"]["tasks"][0]["node_id"],"compute");
    }
}
