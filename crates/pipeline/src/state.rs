//! Single-writer state actor with monotonic `state_rev` and snapshot broadcast.

use core_model::{ActualState, AdminIntent, EndpointId, PortStateView, StateSnapshot};
use std::sync::{mpsc, Arc, Mutex};

struct StateInner {
    snapshot: StateSnapshot,
    subscribers: Vec<mpsc::Sender<StateSnapshot>>,
}

#[derive(Clone)]
pub struct StateActor {
    inner: Arc<Mutex<StateInner>>,
}

impl StateActor {
    pub fn new(workspace_path: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(StateInner {
                snapshot: StateSnapshot {
                    state_rev: 0,
                    workspace_path: workspace_path.into(),
                    human_lock: false,
                    ports: Vec::new(),
                },
                subscribers: Vec::new(),
            })),
        }
    }

    pub fn subscribe(&self) -> mpsc::Receiver<StateSnapshot> {
        let (tx, rx) = mpsc::channel();
        self.inner.lock().unwrap().subscribers.push(tx);
        rx
    }

    pub fn snapshot(&self) -> StateSnapshot {
        self.inner.lock().unwrap().snapshot.clone()
    }

    pub fn state_rev(&self) -> u64 {
        self.inner.lock().unwrap().snapshot.state_rev
    }

    pub fn ensure_port(&self, endpoint_id: impl Into<String>, actual: ActualState) {
        let endpoint_id = EndpointId(endpoint_id.into());
        self.mutate(|snap| {
            if snap.ports.iter().any(|p| p.endpoint_id == endpoint_id) {
                return false;
            }
            snap.ports.push(PortStateView {
                endpoint_id,
                actual_state: actual,
                admin_intent: AdminIntent::Auto,
            });
            true
        });
    }

    pub fn set_actual_state(&self, endpoint_id: &str, actual: ActualState) -> u64 {
        let ep = EndpointId(endpoint_id.to_string());
        self.mutate(|snap| {
            if let Some(port) = snap.ports.iter_mut().find(|p| p.endpoint_id == ep) {
                if port.actual_state != actual {
                    port.actual_state = actual;
                    return true;
                }
                return false;
            }
            snap.ports.push(PortStateView {
                endpoint_id: ep,
                actual_state: actual,
                admin_intent: AdminIntent::Auto,
            });
            true
        })
    }

    pub fn set_admin_intent(&self, endpoint_id: &str, intent: AdminIntent) -> u64 {
        let ep = EndpointId(endpoint_id.to_string());
        self.mutate(|snap| {
            if let Some(port) = snap.ports.iter_mut().find(|p| p.endpoint_id == ep) {
                if port.admin_intent != intent {
                    port.admin_intent = intent;
                    return true;
                }
                return false;
            }
            snap.ports.push(PortStateView {
                endpoint_id: ep,
                actual_state: ActualState::Offline,
                admin_intent: intent,
            });
            true
        })
    }

    pub fn admin_intent(&self, endpoint_id: &str) -> Option<AdminIntent> {
        self.inner
            .lock()
            .unwrap()
            .snapshot
            .ports
            .iter()
            .find(|p| p.endpoint_id.0 == endpoint_id)
            .map(|p| p.admin_intent)
    }

    pub fn actual_state(&self, endpoint_id: &str) -> Option<ActualState> {
        self.inner
            .lock()
            .unwrap()
            .snapshot
            .ports
            .iter()
            .find(|p| p.endpoint_id.0 == endpoint_id)
            .map(|p| p.actual_state)
    }

    pub fn set_human_lock(&self, locked: bool) -> u64 {
        self.mutate(|snap| {
            if snap.human_lock != locked {
                snap.human_lock = locked;
                true
            } else {
                false
            }
        })
    }

    pub fn remove_port(&self, endpoint_id: &str) -> u64 {
        let ep = EndpointId(endpoint_id.to_string());
        self.mutate(|snap| {
            let before = snap.ports.len();
            snap.ports.retain(|p| p.endpoint_id != ep);
            snap.ports.len() != before
        })
    }

    pub fn bump(&self) -> u64 {
        self.mutate(|_| true)
    }

    fn mutate(&self, f: impl FnOnce(&mut StateSnapshot) -> bool) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let changed = f(&mut inner.snapshot);
        if changed {
            inner.snapshot.state_rev = inner.snapshot.state_rev.wrapping_add(1);
            let snap = inner.snapshot.clone();
            inner
                .subscribers
                .retain(|tx| tx.send(snap.clone()).is_ok());
        }
        inner.snapshot.state_rev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_rev_is_monotonic_and_broadcasts_snapshots() {
        let actor = StateActor::new("/tmp/ws/workspace.toml");
        let rx = actor.subscribe();
        assert_eq!(actor.state_rev(), 0);
        actor.ensure_port("d1.uart", ActualState::Offline);
        assert_eq!(actor.state_rev(), 1);
        let rev2 = actor.set_actual_state("d1.uart", ActualState::Connected);
        assert_eq!(rev2, 2);
        // No-op mutation must not bump state_rev.
        assert_eq!(actor.set_actual_state("d1.uart", ActualState::Connected), 2);
        let rev3 = actor.set_admin_intent("d1.uart", AdminIntent::PausedByHuman);
        assert_eq!(rev3, 3);
        let rev4 = actor.set_human_lock(true);
        assert_eq!(rev4, 4);

        let snap1 = rx.try_recv().unwrap();
        let snap2 = rx.try_recv().unwrap();
        let snap3 = rx.try_recv().unwrap();
        let snap4 = rx.try_recv().unwrap();
        assert_eq!(snap1.state_rev, 1);
        assert_eq!(snap2.state_rev, 2);
        assert_eq!(snap2.ports[0].actual_state, ActualState::Connected);
        assert_eq!(snap3.ports[0].admin_intent, AdminIntent::PausedByHuman);
        assert!(snap4.human_lock);
        assert_eq!(actor.admin_intent("d1.uart"), Some(AdminIntent::PausedByHuman));
        assert_eq!(actor.actual_state("d1.uart"), Some(ActualState::Connected));
    }
}
