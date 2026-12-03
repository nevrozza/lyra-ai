//! Read-only, bounded compute status for the paired owner UI.
//! This is an explicit export, not serialization of App, Snapshot, process
//! lists, paths, provider credentials or the ordinary dashboard response.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use lyra_protocol::{client_link::Handle, client_tls::Host};
use serde_json::{Value, json};
use super::{App, providers::Provider, runtime};

const INTERVAL: Duration = Duration::from_secs(6);
const MAX_MODELS: usize = 128;
const MAX_NAME_CHARS: usize = 160;

fn names(models: Option<&[String]>) -> Value {
    match models {
        Some(models) => json!({
            "names": models.iter().take(MAX_MODELS)
                .map(|name| name.chars().take(MAX_NAME_CHARS).collect::<String>())
                .collect::<Vec<_>>(),
            "total": models.len(),
        }),
        None => Value::Null,
    }
}

// Export only labels of advertised or resident models, keeping the status
// frame bounded and retaining provider-qualified identity keys.
fn paired_labels(labels:&BTreeMap<String,String>,models:impl Iterator<Item=String>)->BTreeMap<String,String>{
    let mut result=BTreeMap::new();
    let mut bytes=0usize;
    for id in models{
        if id.chars().count()>MAX_NAME_CHARS||result.contains_key(&id){continue}
        let Some(label)=labels.get(&id).filter(|s|!s.trim().is_empty()&&!s.chars().any(char::is_control)) else{continue};
        let label=label.chars().take(MAX_NAME_CHARS).collect::<String>();
        let cost=serde_json::to_string(&(&id,&label)).map_or(usize::MAX,|s|s.len()+4);
        if cost>24*1024usize-bytes{continue}
        bytes+=cost;result.insert(id,label);
    }
    result
}

async fn snapshot(app: &Arc<App>, host: &Host, device: &str) -> Value {
    // Share existing hardware/Ollama sampling with runtime profiling.
    // No model loads, benchmark registrations or extra inference calls.
    let metrics = runtime::sample_metrics(app, false).await;
    let hardware = metrics.hardware_summary();
    let loaded = metrics.models.as_ref().map(|models| models.iter().take(32).map(|model| json!({
        "name": model.name.chars().take(MAX_NAME_CHARS).collect::<String>(),
        "size_vram": model.size_vram,
        "context_length": model.context_length,
    })).collect::<Vec<_>>());
    let store = app.clone();
    let (strata, residency, ollama_managed, strata_managed) = tokio::task::spawn_blocking(move || {
        let provider = Provider::RustingStrata;
        let catalog = provider.catalog(&store).ok();
        let residency = provider.pi(Some(&store)).ok()
            .and_then(|worker| store.strata_models.residency(&worker).ok());
        let ollama_managed = store.ollama_service.managed_running().ok();
        let strata_managed = store.strata_models.confirmed_stopped().ok().map(|stopped| !stopped);
        (catalog, residency, ollama_managed, strata_managed)
    }).await.unwrap_or_default();
    let resident=serde_json::to_value(&residency).unwrap_or_default();
    let advertised=metrics.installed_models().into_iter().flatten().take(MAX_MODELS).cloned()
        .chain(strata.iter().flatten().take(MAX_MODELS).cloned())
        .chain(metrics.models.iter().flatten().take(32).map(|model|model.name.clone()))
        .chain(resident["model"].as_str().map(str::to_owned));
    let labels=paired_labels(&app.catalog_cache.lock().await.display_labels(),advertised);
    let (active, busy) = app.global_activity();
    let viewer_enabled = host.viewer_enabled_for(device);
    // Only the already approved client project names. No filesystem paths,
    // prompts, local projects or command state are exported.
    let viewer_projects = if viewer_enabled {
        app.compute.as_ref().map(|compute| {
            let roots = compute.roots.read().expect("compute roots");
            roots.values().take(64).map(|root| root.name.chars().take(MAX_NAME_CHARS).collect::<String>()).collect::<Vec<_>>()
        })
    } else { None };
    json!({
        "hardware": hardware,
        "text_stream": true,
        "text_system": true,
        "client_pi": true,
        "inference_model_labels": labels,
        "active_tasks": active,
        "engine_control": host.engine_control_for(device),
        "viewer_enabled": viewer_enabled,
        "viewer_projects": viewer_projects,
        "busy": busy,
        "ollama": {
            "catalog": names(metrics.installed_models()),
            "managed": ollama_managed,
            "loaded": loaded,
        },
        "rustingstrata": {
            "catalog": names(strata.as_deref()),
            "managed": strata_managed,
            "residency": residency,
        },
    })
}

pub(super) async fn publish(app: Arc<App>, handle: Handle, host: Arc<Host>, device: String) {
    let mut timer = tokio::time::interval(INTERVAL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut closed = handle.closed();
    loop {
        tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => break,
            _ = timer.tick() => {}
        }
        let status = snapshot(&app, &host, &device).await;
        if let Err(error) = handle.publish_status(status) {
            if *closed.borrow() { break; }
            // Never turn failure to export telemetry into a work failure.
            eprintln!("Compute status not published: {:?}", error.kind());
        }
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn paired_model_labels_preserve_exact_engine_identity(){
        let labels=BTreeMap::from([
            ("qwen:latest".into(),"Ollama short".into()),
            ("rustingstrata::qwen:latest".into(),"RS short".into()),
            ("removed".into(),"Hidden".into()),
            ("bad".into(),"\ninvalid".into()),
        ]);
        let out=paired_labels(&labels,["qwen:latest","rustingstrata::qwen:latest","bad"].into_iter().map(str::to_owned));
        assert_eq!(out.len(),2);
        assert_eq!(out["qwen:latest"],"Ollama short");
        assert_eq!(out["rustingstrata::qwen:latest"],"RS short");
    }
}
