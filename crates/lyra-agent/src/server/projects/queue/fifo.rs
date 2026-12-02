//! Host-global durable ordering, shared by every authorized project catalog.
//! Reserve the number before committing a catalog. Gaps after failed writes
//! are harmless; reusing a number after a restart is not.
use std::{collections::BTreeSet, fs, io, path::PathBuf, sync::{Arc, Mutex, MutexGuard}};
use super::Result;

#[derive(Default)]
pub(in crate::server) struct Order {
    path: Option<PathBuf>,
    state: Mutex<State>,
    changed: tokio::sync::Notify,
}

#[derive(Default)]
pub(super) struct State {
    last: u64,
    direct: BTreeSet<u64>,
}

impl Order {
    pub(in crate::server) fn load(path: PathBuf) -> io::Result<Self> {
        let last = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<u64>(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        Ok(Self { path: Some(path), state: Mutex::new(State { last, direct: BTreeSet::new() }), changed: Default::default() })
    }

    pub(in crate::server) fn wake(&self) { self.changed.notify_one(); }

    pub(super) async fn changed(&self) { self.changed.notified().await; }

    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("FIFO order")
    }

    // Call while holding the lock until the corresponding catalog commit
    // completes; the scheduler reads all catalogs under the same lock.
    pub(super) fn stamp(&self, state: &mut State) -> Result<u64> {
        let next = state.last.checked_add(1)
            .ok_or_else(|| super::super::storage(io::Error::other("FIFO sequence exhausted")))?;
        if let Some(path) = &self.path {
            lyra_workspace::storage::write_json(path, &next).map_err(super::super::storage)?;
        }
        state.last = next;
        self.wake();
        Ok(next)
    }

    pub(super) fn direct(self: &Arc<Self>) -> Result<Ticket> {
        let mut state = self.lock();
        let id = self.stamp(&mut state)?;
        state.direct.insert(id);
        Ok(Ticket { order: self.clone(), id })
    }
}

impl State {
    pub(super) fn first_direct(&self) -> Option<u64> {
        self.direct.first().copied()
    }
}

// Direct chat requests are ephemeral; no automatic replay after disconnect
// or process restart. Drop removes the waiter even if its caller is aborted.
pub(super) struct Ticket {
    order: Arc<Order>,
    pub(super) id: u64,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.order.lock().direct.remove(&self.id);
        self.order.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_survives_restart_and_waiters_are_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue-order.json");
        let order = Arc::new(Order::load(path.clone()).unwrap());
        let a = order.direct().unwrap();
        let b = order.direct().unwrap();
        assert_eq!(order.lock().first_direct(), Some(a.id));
        drop(a);
        assert_eq!(order.lock().first_direct(), Some(b.id));
        let last = b.id;
        drop(b);
        drop(order);
        let reopened = Order::load(path).unwrap();
        assert_eq!(reopened.lock().first_direct(), None);
        assert_eq!(reopened.stamp(&mut reopened.lock()).unwrap(), last + 1);
    }
}
