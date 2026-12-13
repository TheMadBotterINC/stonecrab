//! Registration and deferred deletion belong to one Session, even across reconnects.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Wake, Waker};
use std::time::Duration;

use super::{Session, Stream, exchange, malformed};
use crate::future::{WakerSlots, wake_all};
use crate::{ErrorKind, PlcError, Result, SubscriptionSender};

#[derive(Default)]
pub(in crate::opcua) struct Hub {
    pub(in crate::opcua) owner: std::sync::Weak<crate::opcua::connection::Lifecycle>,
    registry: Mutex<Registry>,
    pub(super) engine: tokio::sync::Mutex<exchange::Engine>,
    pub(super) signal: Arc<Signal>,
}

#[derive(Default)]
pub(super) struct Registry {
    pub(super) routes: BTreeMap<u32, Route>,
    pub(super) deleting: BTreeSet<u32>,
    pub(super) creating: BTreeSet<u32>,
    pub(super) closed: bool,
    pending: usize,
    allocated: u32,
}

pub(super) struct Route {
    pub(super) sender: Arc<SubscriptionSender>,
    pub(super) stream: Option<Stream>,
    pub(super) interval: Duration,
}

// The future stored by the session must not own a subscriber's task waker.
// Register waiters on a separate notification object and release them on cancellation.
#[derive(Default)]
pub(super) struct Signal(Mutex<WakerSlots>);

impl Signal {
    pub(super) fn notify(&self) {
        let wakers = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain();
        wake_all(wakers);
    }
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.notify();
    }
}

pub(super) struct Listener<'a> {
    signal: &'a Signal,
    slot: Option<u64>,
}

impl Listener<'_> {
    pub(super) fn register(&mut self, waker: &Waker) {
        let old = self
            .signal
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .register(&mut self.slot, waker);
        drop(old);
    }

    pub(super) fn clear(&mut self) {
        if let Some(slot) = self.slot.take() {
            let old = self
                .signal
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .release(slot);
            drop(old);
        }
    }
}

impl Drop for Listener<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Hub {
    pub(super) fn listen(&self) -> Listener<'_> {
        Listener {
            signal: &self.signal,
            slot: None,
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // All setup, live and retired entries count against the same finite bound.
    pub(super) fn reserve<'a>(
        &'a self,
        session: &'a Session,
        count: usize,
        limit: usize,
    ) -> Result<Reservation<'a>> {
        let mut state = self.lock();
        if state.closed {
            return Err(disconnected());
        }
        if state
            .pending
            .saturating_add(state.routes.len())
            .saturating_add(state.deleting.len())
            >= limit
        {
            return Err(PlcError::new(
                ErrorKind::ResourceLimit,
                "subscription limit reached",
            ));
        }
        let base = state.allocated;
        state.allocated = u32::try_from(count)
            .ok()
            .and_then(|n| base.checked_add(n))
            .ok_or_else(|| {
                PlcError::new(ErrorKind::ResourceLimit, "client handle range exhausted")
            })?;
        state.pending = state.pending.saturating_add(1);
        drop(state);
        Ok(Reservation {
            session,
            base,
            transmitted: AtomicBool::new(false),
            id: None,
        })
    }

    pub(super) fn remove(&self, id: u32, reason: Option<ErrorKind>) {
        let route = {
            let mut state = self.lock();
            let Some(route) = state.routes.remove(&id) else {
                return;
            };
            state.deleting.insert(id);
            drop(state);
            route
        };
        route.sender.finish(reason);
        self.signal.notify();
    }

    pub(in crate::opcua) fn terminate(&self, reason: Option<ErrorKind>) {
        let routes = {
            let mut state = self.lock();
            state.closed = true;
            state.deleting.clear();
            std::mem::take(&mut state.routes)
        };
        for route in routes.into_values() {
            route.sender.finish(reason);
        }
        self.signal.notify();
    }
}

fn disconnected() -> PlcError {
    PlcError::new(ErrorKind::Disconnected, "subscription Session ended")
}

/// A cancelled setup either leaves a known id for deletion, or retires a
/// Session whose peer may have created an unidentifiable subscription.
pub(super) struct Reservation<'a> {
    session: &'a Session,
    pub(super) base: u32,
    pub(super) transmitted: AtomicBool,
    id: Option<u32>,
}

impl Reservation<'_> {
    pub(super) fn created(&mut self, id: u32) -> Result<()> {
        let mut state = self.session.pump.lock();
        if state.routes.contains_key(&id)
            || state.deleting.contains(&id)
            || !state.creating.insert(id)
        {
            return Err(malformed("duplicate subscription id"));
        }
        drop(state);
        self.id = Some(id);
        Ok(())
    }

    pub(super) fn install(mut self, stream: Stream, sender: SubscriptionSender) -> Result<()> {
        let mut state = self.session.pump.lock();
        if state.closed {
            return Err(disconnected());
        }
        self.id = None;
        self.transmitted.store(false, Ordering::Relaxed);
        state.creating.remove(&stream.id);
        state.routes.insert(
            stream.id,
            Route {
                interval: stream.revised,
                stream: Some(stream),
                sender: Arc::new(sender),
            },
        );
        drop(state);
        self.session.pump.signal.notify();
        Ok(())
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let pump = &self.session.pump;
        {
            let mut state = pump.lock();
            state.pending = state.pending.saturating_sub(1);
            if let Some(id) = self.id {
                state.creating.remove(&id);
                if !state.closed {
                    state.deleting.insert(id);
                }
            }
        }
        if self.id.is_none() && self.transmitted.load(Ordering::Acquire) {
            self.session.lane.fail(disconnected());
            pump.terminate(Some(ErrorKind::Disconnected));
            if let Some(owner) = pump.owner.upgrade() {
                owner.observe_failure();
            }
        }
        pump.signal.notify();
    }
}

pub(super) struct Ticket {
    pub(super) session: Arc<Session>,
    pub(super) id: u32,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.session.pump.remove(self.id, None);
    }
}

#[cfg(test)]
#[cfg(feature = "testkit")]
pub(super) mod tests;
