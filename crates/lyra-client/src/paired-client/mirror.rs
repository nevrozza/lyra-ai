//! Bounded, volatile display projection. Never send paths, grants, tool
//! arguments, credentials, native session files or turns assigned elsewhere.
use std::{collections::BTreeSet,io};
use serde_json::{Value,json};
use super::{projects::Approved,task_queue::Queue,text_chats::Chats,http::conversation_from_stores};
const BUDGET:usize=lyra_protocol::client_link::MAX_MIRROR_BYTES-4096;
fn short(value:&Value,limit:usize)->String{
    let s=value.as_str().unwrap_or_default();
    s[..s.floor_char_boundary(s.len().min(limit))].to_owned()
}
fn turn(t:&Value)->Value{
    let progress=&t["progress"];
    let mut row=json!({"request_id":t["request_id"],"mode":t["mode"],"status":t["status"],"model":short(&t["model"],512),
        "prompt":short(&t["prompt"],8192),"text":short(if progress["text"].is_string(){&progress["text"]}else{&t["text"]},16000),
        "reasoning":short(if progress["reasoning"].is_string(){&progress["reasoning"]}else{&t["reasoning"]},8000),
        "error":short(&t["error"],1024),"usage":t["usage"]});
    if let Some(tools)=progress["tools"].as_array(){row["tools"]=json!(tools.iter().take(8).map(|t|json!({"name":short(&t["name"],64),"phase":short(&t["phase"],32)})).collect::<Vec<_>>());}
    row
}
pub(super) fn snapshot(queue:&Queue,text:&Chats,approved:&[Approved],ids:&BTreeSet<String>,node:&str)->io::Result<Value>{
    let mut projects=Vec::<Value>::new();let mut used=256;let mut truncated=false;
    for p in approved.iter().filter(|p|ids.contains(&p.project.id)&&p.worker_nodes.contains(node)){
        if p.guard.check().is_err(){continue}
        let id=&p.project.id;
        let catalog=conversation_from_stores(queue,text,id,None)?;
        let mut rows=catalog["chats"].as_array().cloned().unwrap_or_default().into_iter().enumerate().collect::<Vec<_>>();
        // Prioritize active conversations for the bounded mirror, but keep
        // their original creation order in the emitted tree.
        rows.sort_by_key(|(_,r)|!matches!(r["status"].as_str(),Some("running"|"stopping"|"queued")));
        let mut chats=Vec::new();
        let mut project=json!({"id":id,"name":short(&json!(p.project.name),480),"groups":[],"chats":[]});
        for (order,chat) in rows{
            let Some(chat_id)=chat["id"].as_str() else{continue};
            let view=conversation_from_stores(queue,text,id,Some(chat_id))?;
            let matching=view["turns"].as_array().into_iter().flatten().filter(|t|t["node_id"]==node).collect::<Vec<_>>();
            if matching.is_empty(){continue}
            if matching.len()>8{truncated=true;}
            let last=matching.last().expect("matching turn");
            let mut item=json!({"id":chat_id,"name":short(&chat["name"],480),"group_id":chat["group_id"],"creation_order":chat["creation_order"],"mode":last["mode"],"status":last["status"],"turns":[]});
            let mut turns=Vec::new();
            for t in matching.iter().rev().take(8){
                let row=turn(t);let size=serde_json::to_vec(&row)?.len()+8;
                if used+size>BUDGET{truncated=true;break}
                used+=size;turns.push(row);
            }
            turns.reverse();item["turns"]=json!(turns);
            let overhead=serde_json::to_vec(&item)?.len().saturating_sub(serde_json::to_vec(&item["turns"])?.len())+32;
            if used+overhead>BUDGET{truncated=true;break}
            used+=overhead;chats.push((order,item));
        }
        chats.sort_by_key(|(order,_)|*order);
        let chats=chats.into_iter().map(|(_,item)|item).collect::<Vec<_>>();
        let groups=catalog["groups"].as_array().into_iter().flatten().filter(|g|chats.iter().any(|c|c["group_id"]==g["id"])).map(|g|json!({"id":g["id"],"creation_order":g["creation_order"],"name":short(&g["name"],480)})).collect::<Vec<_>>();
        let extra=serde_json::to_vec(&project)?.len()+serde_json::to_vec(&groups)?.len()+32;
        if used+extra>BUDGET{truncated=true;break}
        used+=extra;project["groups"]=json!(groups);project["chats"]=json!(chats);projects.push(project);
    }
    let value=json!({"projects":projects,"truncated":truncated});
    if serde_json::to_vec(&value)?.len()>BUDGET{return Err(io::Error::other("Mirror exceeded budget"))}
    Ok(value)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn projection_does_not_export_tool_payloads(){
        let v=turn(&json!({"node_id":"pc:secret","prompt":"hello","progress":{"text":"stream","tools":[{"name":"read","phase":"returned","arguments":"secret","result":"private"}]},"path":"/private"}));
        assert_eq!(v["text"],"stream");assert_eq!(v["tools"][0],json!({"name":"read","phase":"returned"}));
        assert!(v.get("path").is_none());assert!(v.get("node_id").is_none());
    }
}
