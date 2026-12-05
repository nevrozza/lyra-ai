//! Owner-only, versioned portable settings. Device credentials and runtime
//! state never enter the archive. Import is additive for projects/MCP/skills.
use super::*;
use serde::Serialize;
use crate::projects::{PortableProject,ProjectImport};

const FORMAT:&str="lyra-client-settings";
const VERSION:u32=1;
const BODY_LIMIT:usize=96*1024*1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection { agents:bool, skills:bool, mcp:bool, project_ids:Vec<String> }

#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct AgentPreferences { global:String, code_mode:bool }

#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    format:String, version:u32,
    agents:Option<AgentPreferences>,
    skills:Option<Vec<skills::PortableSkill>>,
    mcp:Option<Config>,
    projects:Vec<PortableProject>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    backup:Backup,
    projects:Vec<ProjectImport>,
    agents:bool, skills:bool, mcp:bool,
}

fn bad(message:impl std::fmt::Display)->Error{(StatusCode::BAD_REQUEST,message.to_string())}
fn sanitize(config:&mut Config){
    for server in config.mcp_servers.values_mut(){
        server.env.clear();
        server.headers.clear();
        server.enabled=false;
        server.access=mcp_settings::AccessMode::AskUser;
    }
}

pub(super) fn routes()->Router<Arc<StateData>>{
    Router::new()
        .route("/local/settings-transfer/export",post(export))
        .route("/local/settings-transfer/import",post(import).layer(DefaultBodyLimit::max(BODY_LIMIT)))
}

async fn export(State(state):State<Arc<StateData>>,Json(input):Json<Selection>)->Result<Json<Backup>,Error>{
    tokio::task::spawn_blocking(move||{
        let settings=&state.agent_settings;
        let agents=if input.agents { Some(AgentPreferences{global:settings.global().map_err(failed)?,code_mode:settings.code_mode_enabled()}) } else {None};
        let skills=if input.skills {Some(settings.skills.export_portable().map_err(failed)?)}else{None};
        let mcp=if input.mcp {let mut config=settings.mcp.load_blocking().map_err(failed)?;sanitize(&mut config);Some(config)}else{None};
        let projects=state.projects.export_portable(&input.project_ids).map_err(bad)?;
        let backup=Backup{format:FORMAT.into(),version:VERSION,agents,skills,mcp,projects};
        if serde_json::to_vec(&backup).map_err(failed)?.len()>BODY_LIMIT-1024*1024 {return Err(bad("Архив слишком большой"))}
        Ok(Json(backup))
    }).await.map_err(failed)?
}

// Each independent category reports its result. Project registration itself
// is transactional. Do not retry successful categories after a later error.
async fn import(State(state):State<Arc<StateData>>,Json(input):Json<Restore>)->Result<Json<Value>,Error>{
    let Restore{backup,projects,agents,skills,mcp}=input;
    if backup.format!=FORMAT||backup.version!=VERSION||backup.projects.len()>64{return Err(bad("Неподдерживаемый формат архива"))}
    if projects.iter().any(|input|!backup.projects.contains(&input.project)){return Err(bad("Выбранный проект отсутствует в архиве"))}
    if agents&&backup.agents.is_none()||skills&&backup.skills.is_none()||mcp&&backup.mcp.is_none(){return Err(bad("В архиве отсутствует выбранный раздел"))}
    if let Some(a)=backup.agents.as_ref().filter(|_|agents){
        if a.global.len()>MAX_AGENTS||a.global.contains('\0'){return Err(bad("Некорректный AGENTS.md"))}
    }
    let settings=state.agent_settings.clone();
    let mut results=Vec::new();
    if !projects.is_empty(){
        let result=tokio::task::spawn_blocking({let state=state.clone();move||state.projects.import_portable(projects)}).await.map_err(failed)?;
        match result{Ok(ids)=>results.push(json!({"section":"projects","ok":true,"count":ids.len()})),Err(e)=>return Ok(Json(json!({"results":[{"section":"projects","ok":false,"error":e.to_string()}]})))}
    }
    if let Some(packages)=backup.skills.filter(|_|skills){
        let result=tokio::task::spawn_blocking({let settings=settings.clone();move||settings.skills.import_portable(packages)}).await.map_err(failed)?;
        results.push(match result{Ok(names)=>json!({"section":"skills","ok":true,"count":names.len()}),Err((_,error))=>json!({"section":"skills","ok":false,"error":error})});
    }
    if let Some(mut incoming)=backup.mcp.filter(|_|mcp){
        sanitize(&mut incoming);
        settings.mcp_runtime.invalidate();
        let result=settings.mcp.update(move|current|{
            let mut count=0;
            for (name,server) in incoming.mcp_servers{
                let key=name.replace('-',"_").to_ascii_lowercase();
                if current.mcp_servers.keys().any(|old|old.replace('-',"_").to_ascii_lowercase()==key){continue}
                current.mcp_servers.insert(name,server);count+=1;
            }
            if serde_json::to_vec(current).map_err(|_|bad("Некорректный MCP"))?.len()>64*1024{return Err(bad("Слишком большая конфигурация MCP"))}
            Ok(json!(count))
        }).await;
        settings.mcp_runtime.invalidate();
        results.push(match result{Ok(count)=>json!({"section":"mcp","ok":true,"count":count}),Err((_,error))=>json!({"section":"mcp","ok":false,"error":error})});
    }
    if let Some(a)=backup.agents.filter(|_|agents){
        let result=tokio::task::spawn_blocking(move||->io::Result<()>{
            let previous=AgentPreferences{global:settings.global()?,code_mode:settings.code_mode_enabled()};
            let backup_dir=crate::private_child(&crate::data_directory(),"settings-backups")?;
            let mut file=tempfile::Builder::new().prefix("agents-").suffix(".json").tempfile_in(backup_dir)?;
            serde_json::to_writer(&mut file,&previous)?;
            file.as_file().sync_all()?;
            file.keep().map_err(|e|e.error)?;
            save_agents(&settings.agents,&a.global)?;
            if let Err(e)=settings.set_code_mode(a.code_mode){save_agents(&settings.agents,&previous.global)?;return Err(e)}
            Ok(())
        }).await.map_err(failed)?;
        results.push(match result{Ok(())=>json!({"section":"agents","ok":true}),Err(e)=>json!({"section":"agents","ok":false,"error":e.to_string()})});
    }
    Ok(Json(json!({"results":results})))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn mcp_import_clears_credentials_and_disables_servers(){
        let mut config:Config=serde_json::from_value(json!({"mcpServers":{"local":{"command":"node","env":{"SECRET":"value"},"access":"allowed"},"remote":{"url":"https://example.com/mcp","headers":{"Authorization":"secret"}}}})).unwrap();
        sanitize(&mut config);
        assert!(config.mcp_servers.values().all(|s|!s.enabled&&s.env.is_empty()&&s.headers.is_empty()&&s.access==mcp_settings::AccessMode::AskUser));
    }
}
