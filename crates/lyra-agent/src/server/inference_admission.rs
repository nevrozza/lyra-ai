//! FIFO admission for paired inference, independent of Client projects.
use super::App;
use tokio::sync::{Mutex, MutexGuard, watch};
use crate::run::Snapshot;

/// Only the first pending request waits for the physical engine. Tokio's FIFO
/// mutex queues later callers; dropping a cancelled future releases its place.
/// Keep the engine admission lock until the caller reserves the snapshot.
pub(super) async fn acquire(app: &App) -> Result<MutexGuard<'_, ()>, String> {
    acquire_inner(&app.inference_waiters, &app.context_admission, &app.task).await
}

async fn acquire_inner<'a>(waiters: &Mutex<()>, physical: &'a Mutex<()>, task: &watch::Sender<Snapshot>) -> Result<MutexGuard<'a, ()>, String> {
    let _turn = waiters.lock().await;
    let mut state = task.subscribe();
    loop {
        let admission = physical.lock().await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::DelegationScope;
    use std::time::Duration;

    #[tokio::test]
    async fn fresh_compute_requires_no_project_queue() {
        let waiters = Mutex::new(());
        let physical = Mutex::new(());
        let (task, _) = watch::channel(Snapshot::new(None));
        let guard = tokio::time::timeout(Duration::from_secs(1), acquire_inner(&waiters, &physical, &task))
            .await.unwrap().unwrap();
        assert!(physical.try_lock().is_err());
        drop(guard);
        assert!(physical.try_lock().is_ok());
    }

    #[tokio::test]
    async fn busy_engine_waits_for_release_and_shutdown_wakes_waiter() {
        let waiters = Mutex::new(());
        let physical = Mutex::new(());
        let (task, _) = watch::channel(Snapshot::new(None));
        let mut id = None;
        task.send_modify(|s| id = s.begin_delegation("model", DelegationScope::Project { session_id: None, work: false }));
        let id = id.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(20), acquire_inner(&waiters, &physical, &task)).await.is_err());
        task.send_modify(|s| s.finish_delegation(id, true));
        let guard = tokio::time::timeout(Duration::from_secs(1), acquire_inner(&waiters, &physical, &task)).await.unwrap().unwrap();
        drop(guard);
        task.send_modify(Snapshot::close);
        assert!(acquire_inner(&waiters, &physical, &task).await.is_err());
    }
}
