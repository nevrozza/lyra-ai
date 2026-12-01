//! Read-only, bounded compute status for the paired owner UI.
//! This is an explicit export, not serialization of App, Snapshot, process
//! lists, paths, provider credentials or the ordinary dashboard response.
use std::{sync::Arc, time::Duration};

use crate::client_link::Handle;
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

async fn snapshot(app: &Arc<App>) -> Value {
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
    let (strata, residency) = tokio::task::spawn_blocking(move || {
        let provider = Provider::RustingStrata;
        let catalog = provider.catalog(&store).ok();
        let residency = provider.pi(Some(&store)).ok()
            .and_then(|worker| store.strata_models.residency(&worker).ok());
        (catalog, residency)
    }).await.unwrap_or_default();
    let active = app.task.borrow().active_delegation_count();
    json!({
        "hardware": hardware,
        "active_tasks": active,
        "ollama": {
            "catalog": names(metrics.installed_models()),
            "loaded": loaded,
        },
        "rustingstrata": {
            "catalog": names(strata.as_deref()),
            "residency": residency,
        },
    })
}

pub(super) async fn publish(app: Arc<App>, handle: Handle) {
    let mut timer = tokio::time::interval(INTERVAL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut closed = handle.closed();
    loop {
        tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => break,
            _ = timer.tick() => {}
        }
        let status = snapshot(&app).await;
        if let Err(error) = handle.publish_status(status) {
            if *closed.borrow() { break; }
            // Never turn failure to export telemetry into a work failure.
            eprintln!("Compute status not published: {:?}", error.kind());
        }
    }
}
