//! Publish inference grants and monitor the authenticated Compute epoch.
//! Compute has no reverse RPC capability. All file operations are local.
use std::{collections::BTreeSet,io,sync::Arc,time::Duration};
use lyra_protocol::client_link::{Handle,Link,Outcome,Request,valid_inference_grants};
use tokio::sync::watch;
use super::{node_access,projects::Approved,task_queue};

struct Ready<'a>(&'a watch::Sender<Option<Handle>>, &'a watch::Sender<BTreeSet<String>>);
impl Drop for Ready<'_> {
    fn drop(&mut self) { self.0.send_replace(None); self.1.send_replace(BTreeSet::new()); }
}

/// Publish additions in place. Removals rotate the admission generation and
/// force a new epoch. Never transfer inference grants across reconnects.
pub(super) async fn serve(
    mut link: Link,
    projects: Arc<super::projects::Live>,
    queue: Arc<task_queue::Queue>,
    text_chats:Arc<super::text_chats::Chats>,
    ready: watch::Sender<Option<Handle>>,
    synced: watch::Sender<BTreeSet<String>>,
    node_id: String,
) -> io::Result<()> {
    let handle=link.handle();
    let (admission,mut updates)=projects.epoch()?;
    let approved=updates.borrow_and_update().clone();
    let initial=approved.iter().filter(|p|admission.is_some()&&p.worker_nodes.contains(&node_id)).collect::<Vec<_>>();
    if admission.as_ref().is_some_and(|a|a.revoked()){handle.close();return Ok(())}
    let mapping = match publish(&handle, &initial, true).await {
        Ok(mapping) => mapping,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(error),
        Err(_) => return Ok(()),
    };
    if admission.as_ref().is_some_and(|admission| admission.revoked()) {
        handle.close();
        return Ok(());
    }
    synced.send_replace(mapping);
    lyra_protocol::client_connection::connection_log("client: project manifest synchronized");
    ready.send_replace(Some(handle.clone()));
    let _ready = Ready(&ready, &synced);
    let sync = sync_additions(&handle, &mut updates, &synced, admission.as_ref(),&node_id);
    tokio::pin!(sync);
    let mut mirror=tokio::time::interval(Duration::from_secs(1));
    mirror.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut revocation = tokio::time::interval(Duration::from_millis(250));
    revocation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result: io::Result<()> = async {
        loop {
            tokio::select! {
                biased;
                _ = revocation.tick() => {
                    if admission.as_ref().map_or_else(||node_access::status().is_ok_and(|s|!s.blocked),|a|a.revoked()) {
                        break;
                    }
                }
                updated = &mut sync => { updated?; break; }
                _=mirror.tick()=>{
                    if admission.as_ref().is_some_and(|a|a.revoked()){break}
                    let ids=synced.borrow().clone();
                    let approved=updates_for_mirror(&projects)?;
                    let snapshot=super::mirror::snapshot(&queue,&text_chats,&approved,&ids,&node_id);
                    if admission.as_ref().is_some_and(|a|a.revoked()){break}
                    if let Ok(snapshot)=snapshot{let _=handle.publish_client_mirror(snapshot);}
                    else{let _=handle.publish_client_mirror(serde_json::json!({"projects":[],"truncated":true}));}
                }
                incoming = link.recv() => {
                    // Reverse requests are rejected by client_link before
                    // dispatch. Defend in depth if the transport changes.
                    if let Some(incoming)=incoming{
                        let (_,reply)=incoming.into_parts();
                        let _=reply.send(Outcome::Error("Compute cannot invoke Client operations".into()));
                        handle.close();
                        return Err(io::Error::new(io::ErrorKind::InvalidData,"Unexpected reverse Compute RPC"));
                    }
                    break;
                }
            }
        }
        Ok(())
    }.await;
    handle.close();
    if let Err(error) = result {
        if error.kind() == io::ErrorKind::InvalidData { return Err(error); }
        eprintln!("Client inference epoch ended: {:?}", error.kind());
    }
    Ok(())
}

fn device_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    let name = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"])
        .output().ok().filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
    #[cfg(not(target_os = "macos"))]
    let name: Option<String> = None;
    name.or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::process::Command::new("hostname").output().ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok()))
        .map(|name| name.trim().to_owned())
        .filter(|name| lyra_protocol::client_link::valid_device_name(name))
}

async fn publish(handle: &Handle, approved: &[&Approved], announce_name: bool) -> io::Result<BTreeSet<String>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Compute PC rejected or returned an invalid project manifest");
    for project in approved {
        project.guard.check().map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("Approved project changed: {error}")))?;
    }
    let project_ids=approved.iter().map(|p|p.project.id.clone()).collect::<Vec<_>>();
    if !valid_inference_grants(&project_ids){return Err(invalid())}
    let reply = loop {
        match handle.call(Request::InferenceGrants { project_ids: project_ids.clone() }, Duration::from_secs(60)).await {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            result => break result?,
        }
    };
    let Outcome::Ok(value) = reply else { return Err(invalid()); };
    if value["inference_only"]!=true{return Err(io::Error::new(io::ErrorKind::InvalidData,"Update Compute: inference-only protocol required"))}
    let acknowledged:Vec<String>=serde_json::from_value(value["project_ids"].clone()).map_err(|_|invalid())?;
    if !valid_inference_grants(&acknowledged){return Err(invalid())}
    let mapping=acknowledged.into_iter().collect::<BTreeSet<_>>();
    if mapping!=project_ids.into_iter().collect::<BTreeSet<_>>(){return Err(invalid())}
    // Older hosts never receive the new message. Keep metadata out of the
    // RPC lifecycle; no extra waiter can close an otherwise healthy epoch.
    if announce_name && value["device_name_supported"].as_bool() == Some(true) {
        let handle = handle.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(name) = device_name() {
                let _ = handle.publish_device_name(name);
            }
        });
    }
    Ok(mapping)
}

async fn sync_additions(
    handle: &Handle,
    updates: &mut watch::Receiver<Arc<Vec<Approved>>>,
    synced: &watch::Sender<BTreeSet<String>>,
    admission: Option<&node_access::Admission>,
    node_id:&str,
) -> io::Result<()> {
    while updates.changed().await.is_ok() {
        let approved = updates.borrow_and_update().clone();
        let Some(admission) = admission else { continue; };
        if admission.revoked() { return Ok(()); }
        let selected=approved.iter().filter(|p|p.worker_nodes.contains(node_id)).collect::<Vec<_>>();
        let mapping = publish(handle, &selected, false).await?;
        if admission.revoked() { return Ok(()); }
        if !synced.borrow().is_subset(&mapping){
            return Err(io::Error::new(io::ErrorKind::InvalidData,"Compute grants changed; reconnect required"));
        }
        synced.send_replace(mapping);
    }
    Ok(())
}


fn updates_for_mirror(projects:&super::projects::Live)->io::Result<Arc<Vec<Approved>>>{
    let (_,updates)=projects.epoch()?;
    let approved=updates.borrow().clone();
    Ok(approved)
}
