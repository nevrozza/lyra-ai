//! Publish inference grants and monitor the authenticated Compute epoch.
//! Compute has no reverse RPC capability. All file operations are local.
use std::{collections::BTreeMap,io,sync::Arc,time::Duration};
use lyra_protocol::client_link::{Handle,Link,Outcome,Request,Project};
use tokio::sync::watch;
use super::{node_access,projects::Approved,task_queue};

struct Ready<'a>(&'a watch::Sender<Option<Handle>>, &'a watch::Sender<BTreeMap<String, u64>>);
impl Drop for Ready<'_> {
    fn drop(&mut self) { self.0.send_replace(None); self.1.send_replace(BTreeMap::new()); }
}

/// Publish additions in place. Removals rotate the admission generation and
/// force a new epoch. Never transfer inference grants across reconnects.
pub(super) async fn serve(
    mut link: Link,
    projects: Arc<super::projects::Live>,
    _queue: Arc<task_queue::Queue>,
    ready: watch::Sender<Option<Handle>>,
    synced: watch::Sender<BTreeMap<String, u64>>,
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

fn grant_record(id:&str)->Project{
    Project{id:id.to_owned(),name:id.to_owned(),root:format!("grant:{id}")}
}
async fn publish(handle: &Handle, approved: &[&Approved], announce_name: bool) -> io::Result<BTreeMap<String, u64>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Compute PC rejected or returned an invalid project manifest");
    for project in approved {
        project.guard.check().map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("Approved project changed: {error}")))?;
    }
    // Do not export the owner's filesystem paths or project names.
    // These placeholders satisfy the transitional manifest shape only.
    let projects=approved.iter().map(|approved|grant_record(&approved.project.id)).collect::<Vec<_>>();
    let reply = loop {
        match handle.call(Request::Projects { projects: projects.clone() }, Duration::from_secs(60)).await {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            result => break result?,
        }
    };
    let Outcome::Ok(value) = reply else { return Err(invalid()); };
    if value["inference_only"]!=true{return Err(io::Error::new(io::ErrorKind::InvalidData,"Update Compute: inference-only protocol required"))}
    let rows = value["projects"].as_array().ok_or_else(invalid)?;
    if rows.len() != projects.len() { return Err(invalid()); }
    let mut mapping = BTreeMap::new();
    let mut ids = std::collections::BTreeSet::new();
    for row in rows {
        let local = row["client_id"].as_str().ok_or_else(invalid)?;
        let remote = row["project_id"].as_u64().filter(|id| *id != 0).ok_or_else(invalid)?;
        if !projects.iter().any(|project| project.id == local)
            || !ids.insert(remote) || mapping.insert(local.to_owned(), remote).is_some() {
            return Err(invalid());
        }
    }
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
    synced: &watch::Sender<BTreeMap<String, u64>>,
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
        // An existing numeric project ID must remain immutable.
        if synced.borrow().iter().any(|(local, remote)| mapping.get(local) != Some(remote)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Compute project mapping changed"));
        }
        synced.send_replace(mapping);
    }
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn inference_grant_contains_only_opaque_id(){
        let id="a".repeat(32);let grant=grant_record(&id);
        assert_eq!(grant.id,id);assert_eq!(grant.name,id);assert_eq!(grant.root,format!("grant:{id}"));
    }
}
