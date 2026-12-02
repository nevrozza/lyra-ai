//! Fixed provider lifecycle operations for a paired device. No remote
//! executable paths, shell commands, model downloads or environment overrides.
use std::sync::Arc;

use lyra_protocol::{
    client_link::{Engine, EngineAction, Handle, Outcome},
    client_tls::Host,
};
use serde_json::json;
use super::App;

pub(super) async fn execute(
    app: Arc<App>,
    host: Arc<Host>,
    device: String,
    handle: Handle,
    engine: Engine,
    action: EngineAction,
) -> Outcome {
    if !host.engine_control_for(&device) {
        return Outcome::Error("Engine control is disabled on the compute PC".into());
    }
    // Same lock as direct and queued delegation admission. Reject instead
    // of silently scheduling a destructive stop behind current work.
    let Ok(admission) = app.context_admission.try_lock() else {
        return Outcome::Error("Lyra is busy; try again after the current operation".into());
    };
    {
        let other_busy = app.other_scope_busy();
        let task = app.task.borrow();
        if other_busy || task.busy() || task.active_delegation_count() != 0 || task.benchmark_model().is_some() {
            return Outcome::Error("Stop or finish active Lyra work before managing engines".into());
        }
    }
    let store = app.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        // Recheck the grant immediately before the local operation, not
        // just on message receipt. Already admitted actions may finish.
        if !host.engine_control_for(&device) || *handle.closed().borrow() || store.task.borrow().closed() {
            return Err("Engine control permission or connection expired".into());
        }
        match (engine, action) {
            (Engine::Ollama, EngineAction::Start) => {
                store.ollama_service.launch_if(&store, || {
                    host.engine_control_for(&device) && !*handle.closed().borrow()
                }).map_err(|(_, message)| message)?;
            }
            (Engine::Ollama, EngineAction::Stop) => {
                store.ollama_service.stop_managed()?;
            }
            (Engine::RustingStrata, EngineAction::Start) => {
                store.strata_models.start_configured_if(|| {
                    host.engine_control_for(&device) && !*handle.closed().borrow() && !store.task.borrow().closed()
                }).map_err(|error| error.to_string())?;
            }
            (Engine::RustingStrata, EngineAction::Stop) => {
                store.strata_models.stop_managed().map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }).await;
    // Invalidate shared telemetry after any attempted operation. A start
    // acknowledgement means launch requested, not a responsive model API.
    app.metrics.lock().await.invalidate();
    drop(admission);
    match result {
        Ok(Ok(())) => Outcome::Ok(json!({"accepted": true})),
        Ok(Err(error)) => {
            eprintln!("Paired engine {engine:?} {action:?} failed: {error}");
            Outcome::Error("Engine operation failed; check the compute PC log and live status".into())
        }
        Err(error) => {
            eprintln!("Paired engine worker failed: {error}");
            Outcome::Error("Engine operation outcome unknown; inspect compute status".into())
        }
    }
}
