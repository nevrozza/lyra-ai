//! Owner-only, versioned portable settings. Device credentials and runtime
//! state never enter the archive. Import is additive for projects/MCP/skills.
use super::*;
use serde::Serialize;
use crate::projects::{PortableProject,ProjectImport};
use crate::{task_queue::PortableWork,text_chats::PortableText,pi_runner::media_store::{self,PortableImage}};
use std::collections::{BTreeMap,BTreeSet};
use zeroize::Zeroizing;
#[path = "settings_transfer_crypto.rs"]
mod crypto;

const FORMAT:&str="lyra-client-settings";
const VERSION:u32=5;
const IMAGE_BUDGET:usize=48*1024*1024;
const BODY_LIMIT:usize=96*1024*1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection { agents:bool, skills:bool, mcp:bool, project_ids:Vec<String>, #[serde(default)] history:bool, #[serde(default)] connections:bool, #[serde(default)] password:Option<String> }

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
    #[serde(default,skip_serializing_if="BTreeMap::is_empty")]
    history:BTreeMap<String,ProjectHistory>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    connections:Option<Connections>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    secrets:Option<crypto::Sealed>,
}
#[derive(Default,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Secrets{api:BTreeMap<String,String>,mcp:Option<Config>}
impl Backup{
    // Bind credentials to the exact visible destination URLs, commands,
    // profile IDs and configuration. Changing any metadata breaks the tag.
    fn credential_aad(&self)->io::Result<Vec<u8>>{
        let mut data=b"lyra-client-settings/secrets/v1\0".to_vec();
        data.extend(serde_json::to_vec(&(&self.connections,&self.mcp))?);
        Ok(data)
    }
}
#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Connections{api:Vec<crate::api_catalog::PortableApi>,hints:crate::connection_hints::Hints,vision:Vec<(String,String)>}

#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct ProjectHistory{work:PortableWork,text:PortableText,work_images:Vec<PortableImage>,chat_images:Vec<PortableImage>}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    backup:Backup,
    projects:Vec<ProjectImport>,
    agents:bool, skills:bool, mcp:bool,
    #[serde(default)] history:bool,
    #[serde(default)] history_retries:Vec<HistoryRetry>,
    #[serde(default)] connections:bool,
    #[serde(default)] password:Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryRetry{source_id:String,project_id:String}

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
        let password=input.password.map(Zeroizing::new);
        if password.as_ref().is_some_and(|p|!crypto::valid_password(p)||!input.connections&&!input.mcp){return Err(bad("Для переноса ключей выбери API или MCP и задай пароль от 12 символов"))}
        let mut secrets=Secrets::default();
        let agents=if input.agents { Some(AgentPreferences{global:settings.global().map_err(failed)?,code_mode:settings.code_mode_enabled()}) } else {None};
        let skills=if input.skills {Some(settings.skills.export_portable().map_err(failed)?)}else{None};
        let mcp=if input.mcp {
            let config=settings.mcp.load_blocking().map_err(failed)?;
            let mut public=Config{mcp_servers:config.mcp_servers.clone()};
            sanitize(&mut public);
            if password.is_some(){
                let mut private=config;
                for server in private.mcp_servers.values_mut(){server.enabled=false;server.access=mcp_settings::AccessMode::AskUser;}
                secrets.mcp=Some(private);
            }
            Some(public)
        }else{None};
        let _admission=crate::http::CONVERSATION_ADMISSION.lock().map_err(|_|failed("Conversation admission unavailable"))?;
        let mut projects=state.projects.export_portable(&input.project_ids).map_err(bad)?;
        let mut history=BTreeMap::new();
        if input.history{
            let base=crate::data_directory();
            let mut remaining=IMAGE_BUDGET;
            let mut history_bytes=0usize;
            for project in &projects{
                let work=state.queue.export_portable(&project.id).map_err(bad)?;
                let text=state.text_chats.export_portable(&project.id).map_err(bad)?;
                let work_images=media_store::export_portable(&base,&project.id,work.assets().map_err(bad)?,&mut remaining).map_err(bad)?;
                let chat_images=media_store::export_portable(&base.join("projects"),&project.id,text.assets().map_err(bad)?,&mut remaining).map_err(bad)?;
                let entry=ProjectHistory{work,text,work_images,chat_images};
                history_bytes=history_bytes.saturating_add(serde_json::to_vec(&entry).map_err(failed)?.len());
                if history_bytes>BODY_LIMIT-1024*1024{return Err(bad("История проектов превышает лимит архива; выбери меньше проектов"))}
                history.insert(project.id.clone(),entry);
            }
        }
        drop(_admission);
        if !projects.is_empty(){
            let nodes=crate::http::execution_nodes(&state);
            let labels=nodes.as_array().into_iter().flatten().filter_map(|row|Some((row["id"].as_str()?.to_owned(),row["name"].as_str()?.to_owned()))).collect::<BTreeMap<_,_>>();
            for project in &mut projects{project.annotate_nodes(&labels);}
        }
        let connections=if input.connections{
            let mut hints=crate::connection_hints::read(&crate::data_directory()).map_err(failed)?;
            let mut endpoints=state.controllers.iter().filter_map(|c|c.view.borrow().endpoint).collect::<Vec<_>>();
            for endpoint in hints.compute{if !endpoints.contains(&endpoint)&&endpoints.len()<8{endpoints.push(endpoint)}}
            hints.compute=endpoints;
            if let Some(webui)=state.webui_session.export_portable(){hints.webui=Some(webui);}
            hints.validate().map_err(bad)?;
            let (api,keys)=state.api_catalog.export_portable_snapshot(password.is_some());
            secrets.api=keys;
            let vision=settings.vision_models().into_iter().filter(|(node,_)|api.iter().any(|p|&p.source_id==node)).collect();
            Some(Connections{api,hints,vision})
        }else{None};
        let mut backup=Backup{format:FORMAT.into(),version:VERSION,agents,skills,mcp,projects,history,connections,secrets:None};
        if let Some(password)=password{backup.secrets=Some(crypto::Sealed::encrypt(&secrets,&password,&backup.credential_aad().map_err(failed)?).map_err(bad)?);}
        if serde_json::to_vec(&backup).map_err(failed)?.len()>BODY_LIMIT-1024*1024 {return Err(bad("Архив слишком большой"))}
        Ok(Json(backup))
    }).await.map_err(failed)?
}

// Each independent category reports its result. Project registration itself
// is transactional. Do not retry successful categories after a later error.
async fn import(State(state):State<Arc<StateData>>,Json(input):Json<Restore>)->Result<Json<Value>,Error>{
    let Restore{mut backup,projects,agents,skills,mcp,history,history_retries,connections,password}=input;
    if backup.format!=FORMAT||!matches!(backup.version,1|2|3|4|VERSION)||backup.projects.len()>64||backup.history.len()>64{return Err(bad("Неподдерживаемый формат архива"))}
    if projects.iter().any(|input|!backup.projects.contains(&input.project)){return Err(bad("Выбранный проект отсутствует в архиве"))}
    let mut sources=projects.iter().map(|p|p.project.id.as_str()).collect::<BTreeSet<_>>();
    let mut targets=BTreeSet::new();
    if projects.len().saturating_add(history_retries.len())>64||history_retries.iter().any(|r|!sources.insert(r.source_id.as_str())||!targets.insert(r.project_id.as_str())||!backup.projects.iter().any(|p|p.id==r.source_id)||!backup.history.contains_key(&r.source_id)){
        return Err(bad("Некорректное повторное восстановление истории"))
    }
    drop(sources);drop(targets);
    if agents&&backup.agents.is_none()||skills&&backup.skills.is_none()||mcp&&backup.mcp.is_none()||connections&&backup.connections.is_none(){return Err(bad("В архиве отсутствует выбранный раздел"))}
    if let Some(a)=backup.agents.as_ref().filter(|_|agents){
        if a.global.len()>MAX_AGENTS||a.global.contains('\0'){return Err(bad("Некорректный AGENTS.md"))}
    }
    // Authenticate before making any change. Never pass decrypted data to the UI.
    let mut secrets=if let Some(password)=password{
        let password=Zeroizing::new(password);
        if !connections&&!mcp{return Err(bad("Выбери API или MCP для восстановления ключей"))}
        let sealed=backup.secrets.take().ok_or_else(||bad("В архиве нет зашифрованных ключей"))?;
        let aad=backup.credential_aad().map_err(failed)?;
        let decoded=tokio::task::spawn_blocking(move||sealed.decrypt::<Secrets>(&password,&aad)).await.map_err(failed)?.map_err(bad)?;
        if let Some(config)=decoded.mcp.as_ref(){
            config.validate().map_err(|_|bad("Некорректные защищённые настройки MCP"))?;
            let mut public=Config{mcp_servers:config.mcp_servers.clone()};sanitize(&mut public);
            if serde_json::to_value(&public).map_err(failed)?!=serde_json::to_value(&backup.mcp).map_err(failed)?{return Err(bad("Защищённые настройки MCP не соответствуют архиву"))}
        }
        decoded
    }else{Secrets::default()};
    let settings=state.agent_settings.clone();
    let mut results=Vec::new();
    if !projects.is_empty()||!history_retries.is_empty(){
        let selected=projects.iter().map(|p|p.project.id.clone()).collect::<Vec<_>>();
        let mut incoming=std::mem::take(&mut backup.history);
        incoming.retain(|id,_|history&&selected.contains(id)||history_retries.iter().any(|r|&r.source_id==id));
        let result=tokio::task::spawn_blocking({let state=state.clone();move||restore_projects(&state,projects,selected,history_retries,incoming)}).await.map_err(failed)?;
        match result{
            Ok(rows)=>results.extend(rows),
            Err(e)=>return Ok(Json(json!({"results":[{"section":"projects","ok":false,"error":e.to_string()}]}))),
        }
    }
    if let Some(config)=backup.connections.filter(|_|connections){
        let keys=std::mem::take(&mut secrets.api);
        let result=tokio::task::spawn_blocking({let state=state.clone();move||->io::Result<Vec<Value>>{
            config.hints.validate()?;
            if config.vision.len()>512||config.vision.iter().any(|(node,model)|!valid_vision_key(node,model)||!config.api.iter().any(|p|&p.source_id==node)){return Err(invalid("Invalid imported API vision preferences"))}
            let mapping=state.api_catalog.import_portable_with_keys(config.api,keys)?;
            let mut rows=vec![json!({"section":"connections","ok":true,"count":mapping.len()})];
            let mut vision=state.agent_settings.vision_models.lock().map_err(|_|invalid("Vision settings unavailable"))?;
            let mut next=vision.clone();
            for (node,model) in config.vision{if let Some(id)=mapping.get(&node){next.insert((id.clone(),model));}}
            if next.len()>512||serde_json::to_vec_pretty(&next)?.len()+1>MAX_AGENTS{
                rows.push(json!({"section":"connection_vision","ok":false,"error":"Лимит настроек моделей; API-профили уже импортированы"}));
            }else if next!=*vision{
                match crate::storage::write_json(&state.agent_settings.vision_file,&next){
                    Ok(())=>*vision=next,
                    Err(e)=>rows.push(json!({"section":"connection_vision","ok":false,"error":e.to_string()})),
                }
            }
            drop(vision);
            rows.push(match crate::connection_hints::merge(&crate::data_directory(),config.hints){
                Ok(count)=>json!({"section":"connection_hints","ok":true,"count":count}),
                Err(e)=>json!({"section":"connection_hints","ok":false,"error":e.to_string()}),
            });
            Ok(rows)
        }}).await.map_err(failed)?;
        match result{Ok(rows)=>results.extend(rows),Err(e)=>results.push(json!({"section":"connections","ok":false,"error":e.to_string()}))}
    }
    if let Some(packages)=backup.skills.filter(|_|skills){
        let result=tokio::task::spawn_blocking({let settings=settings.clone();move||settings.skills.import_portable(packages)}).await.map_err(failed)?;
        results.push(match result{Ok(names)=>json!({"section":"skills","ok":true,"count":names.len()}),Err((_,error))=>json!({"section":"skills","ok":false,"error":error})});
    }
    if let Some(mut incoming)=backup.mcp.filter(|_|mcp){
        sanitize(&mut incoming);
        if let Some(private)=secrets.mcp.take(){incoming=private;}
        for server in incoming.mcp_servers.values_mut(){server.enabled=false;server.access=mcp_settings::AccessMode::AskUser;}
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

fn restore_projects(state:&StateData,projects:Vec<ProjectImport>,selected:Vec<String>,retries:Vec<HistoryRetry>,mut history:BTreeMap<String,ProjectHistory>)->io::Result<Vec<Value>>{
    // The same admission gate as regular conversation creation/deletion.
    let _admission=crate::http::CONVERSATION_ADMISSION.lock().map_err(|_|invalid("Conversation admission unavailable"))?;
    let mut remaining=IMAGE_BUDGET;
    let mut mappings=BTreeMap::new();
    // Validate every selected archive before granting any new project roots.
    for (source,entry) in &mut history{
        entry.work.validate(source)?;
        entry.text.validate(source)?;
        media_store::validate_portable(&entry.work_images,entry.work.assets()?,&mut remaining)?;
        media_store::validate_portable(&entry.chat_images,entry.text.assets()?,&mut remaining)?;
        let mut names=BTreeMap::new();
        for (id,name) in entry.work.chat_names().chain(entry.text.chat_names()){
            if let Some(old)=names.insert(id.to_owned(),name.to_owned()){
                if old!=name{return Err(invalid("Chat and Work names disagree in archive"))}
            }
        }
        let mut ids=BTreeMap::new();
        for id in names.into_keys(){
            let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|e|io::Error::other(e.to_string()))?;
            ids.insert(id,random.iter().map(|b|format!("{b:02x}")).collect::<String>());
        }
        mappings.insert(source.clone(),ids);
    }
    let mut results=Vec::new();
    let mut pairs=Vec::new();
    if !projects.is_empty(){
        let ids=state.projects.import_portable(projects)?;
        let project_mappings=selected.iter().zip(&ids).map(|(source,target)|json!({"source_id":source,"project_id":target})).collect::<Vec<_>>();
        results.push(json!({"section":"projects","ok":true,"count":ids.len(),"project_mappings":project_mappings}));
        pairs.extend(selected.into_iter().zip(ids));
    }
    pairs.extend(retries.into_iter().map(|r|(r.source_id,r.project_id)));
    let base=crate::data_directory();
    for (source,target) in pairs{
        let Some(entry)=history.remove(&source)else{continue};
        let chat_ids=mappings.remove(&source).expect("validated history mapping");
        let group_ids=entry.work.group_ids();
        let result=(||->io::Result<()>{
            state.projects.check_import_source(&target,&source)?;
            state.queue.ensure_import_empty(&target)?;
            state.text_chats.ensure_import_empty(&target)?;
            media_store::import_portable(&base,&target,entry.work_images)?;
            media_store::import_portable(&base.join("projects"),&target,entry.chat_images)?;
            state.queue.import_portable(&source,&target,entry.work,&chat_ids)?;
            if let Err(e)=state.text_chats.import_portable(&source,&target,entry.text,&chat_ids){
                // Undo only the newly added, settled Work records. Never touch
                // pre-existing projects or replay the archive.
                if let Err(rollback)=state.queue.delete_history(&target,&BTreeSet::new(),&BTreeSet::new(),true){
                    return Err(io::Error::other(format!("{e}; Work rollback failed: {rollback}")))
                }
                return Err(e)
            }
            Ok(())
        })();
        results.push(match result{
            Ok(())=>json!({"section":"history","project_id":target,"source_id":source,"ok":true,"group_ids":group_ids}),
            Err(e)=>{
                let retryable=state.projects.check_import_source(&target,&source).is_ok()&&state.queue.ensure_import_empty(&target).is_ok()&&state.text_chats.ensure_import_empty(&target).is_ok();
                json!({"section":"history","project_id":target,"source_id":source,"ok":false,"retryable":retryable,"error":format!("История не восстановлена: {e}. {}",if retryable{"Можно повторить восстановление в этом проекте."}else{"Проверь историю и состояние хранилища; автоматическое повторение заблокировано."})})
            },
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn version_one_archive_without_history_is_accepted(){
        let backup:Backup=serde_json::from_value(json!({"format":FORMAT,"version":1,"agents":null,"skills":null,"mcp":null,"projects":[]})).unwrap();
        assert!(backup.history.is_empty());assert!(backup.secrets.is_none());
    }
    #[test]fn sealed_mcp_credentials_are_bound_to_public_server_config(){
        let mut backup:Backup=serde_json::from_value(json!({"format":FORMAT,"version":VERSION,"agents":null,"skills":null,"projects":[],"mcp":{"mcpServers":{"remote":{"url":"https://example.com/mcp","enabled":false,"access":"ask_user"}}}})).unwrap();
        let private:Config=serde_json::from_value(json!({"mcpServers":{"remote":{"url":"https://example.com/mcp","enabled":false,"access":"ask_user","headers":{"Authorization":"Bearer test-secret"}}}})).unwrap();
        let bundle=Secrets{api:BTreeMap::new(),mcp:Some(private)};
        let password="test-long-password";
        backup.secrets=Some(crypto::Sealed::encrypt(&bundle,password,&backup.credential_aad().unwrap()).unwrap());
        let serialized=serde_json::to_string(&backup).unwrap();
        assert!(!serialized.contains("test-secret"));
        let mut restored:Backup=serde_json::from_str(&serialized).unwrap();
        let decoded:Secrets=restored.secrets.as_ref().unwrap().decrypt(password,&restored.credential_aad().unwrap()).unwrap();
        let private=decoded.mcp.unwrap();
        assert_eq!(private.mcp_servers["remote"].headers["Authorization"],"Bearer test-secret");
        assert!(!private.mcp_servers["remote"].enabled);
        restored.mcp.as_mut().unwrap().mcp_servers.get_mut("remote").unwrap().url=Some("https://other.example/mcp".into());
        assert!(restored.secrets.as_ref().unwrap().decrypt::<Secrets>(password,&restored.credential_aad().unwrap()).is_err());
    }
    #[test]fn mcp_import_clears_credentials_and_disables_servers(){
        let mut config:Config=serde_json::from_value(json!({"mcpServers":{"local":{"command":"node","env":{"SECRET":"value"},"access":"allowed"},"remote":{"url":"https://example.com/mcp","headers":{"Authorization":"secret"}}}})).unwrap();
        sanitize(&mut config);
        assert!(config.mcp_servers.values().all(|s|!s.enabled&&s.env.is_empty()&&s.headers.is_empty()&&s.access==mcp_settings::AccessMode::AskUser));
    }
}
