//! FIFO admission for paired inference, independent of Client projects.
use super::App;
use tokio::sync::MutexGuard;

/// Only the first pending request waits for the physical engine. Tokio's FIFO
/// mutex queues later callers; dropping a cancelled future releases its place.
/// Keep the engine admission lock until the caller reserves the snapshot.
pub(super) async fn acquire(app: &App) -> Result<MutexGuard<'_, ()>, String> {
    let _turn = app.inference_waiters.lock().await;
    let mut state = app.task.subscribe();
    loop {
        let admission = app.context_admission.lock().await;
        {
            let snapshot = state.borrow_and_update();
            if snapshot.closed() {
                return Err("Compute is stopping".into());
            }
            if !snapshot.busy() && snapshot.active_delegation_count() == 0 {
                return Ok(admission);
            }
        }
        drop(admission);
        state.changed().await.map_err(|_| "Compute is stopping".to_owned())?;
    }
}
