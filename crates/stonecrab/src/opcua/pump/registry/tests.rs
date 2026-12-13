//! Session-scoped reservations, resource ownership and receiver notification.

use super::*;
use crate::opcua::responder::Device;
use crate::opcua::{OpcuaDataType, OpcuaDriver};
use crate::testkit::{CountingWaker, FakeClock, FakeTransportFactory, Script, Step, block_on};
use crate::{
    CancellationToken, Clock, Deadline, Driver, QueuePolicy, ResourceLimits, Subscription, TagId,
};

pub(in crate::opcua::pump) fn session() -> Arc<Session> {
    let clock = FakeClock::default();
    let factory = FakeTransportFactory::new(clock.clone());
    factory.push_script(Script::strict(vec![Step::react(
        Device::default().reactor(),
    )]));
    let driver = OpcuaDriver::new()
        .with_clock(Arc::new(clock.clone()))
        .with_transport_factory(Arc::new(factory));
    let config = driver
        .parse_config("opcua://fake:4840/path?security-policy=NONE")
        .unwrap();
    let deadline = Deadline::after(clock.now(), Duration::from_secs(1)).unwrap();
    Arc::new(block_on(driver.open_session(&config, deadline, &CancellationToken::new())).unwrap())
}

fn install(reservation: Reservation<'_>, id: u32) -> Result<Subscription> {
    let stream = Stream {
        id,
        revised: Duration::from_millis(100),
        first_handle: reservation.base.saturating_add(1),
        tags: vec![Some((TagId::new("value")?, OpcuaDataType::DInt))],
        reporting: crate::opcua::pump::Reporting::Changes,
        last: None,
        acknowledge: None,
    };
    let limits = ResourceLimits::builder().build()?;
    let (sender, receiver) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
    reservation.install(stream, sender)?;
    Ok(receiver)
}

#[test]
fn opcua_pump_wakes_live_listeners_once_and_releases_cancelled_slots() {
    let hub = Hub::default();
    let signal = Waker::from(Arc::clone(&hub.signal));
    let current = CountingWaker::new();
    let stale = CountingWaker::new();
    let mut receiver = hub.listen();
    receiver.register(&stale.waker());
    receiver.register(&current.waker());
    receiver.register(&current.waker());
    let mut cancelled = hub.listen();
    cancelled.register(&stale.waker());
    drop(cancelled);
    signal.wake_by_ref();
    assert_eq!(current.count(), 1);
    receiver.register(&current.waker());
    receiver.clear();
    signal.wake();
    assert_eq!(current.count(), 1);
    assert_eq!(stale.count(), 0);
}

#[test]
fn opcua_pending_active_and_retired_subscriptions_share_one_budget() {
    let session = session();
    let hub = &session.pump;
    let mut first = hub.reserve(&session, 1, 1).unwrap();
    let full = || {
        let error = hub.reserve(&session, 1, 1).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::ResourceLimit);
        assert!(error.to_string().contains("subscription limit"));
    };
    full();
    first.created(8).unwrap();
    let mut receiver = install(first, 8).unwrap();
    full();
    drop(Ticket {
        session: Arc::clone(&session),
        id: 8,
    });
    assert!(block_on(receiver.recv()).unwrap().is_none());
    assert_eq!(receiver.end_reason(), None);
    full();
    assert!(hub.lock().deleting.remove(&8));
    let next = hub.reserve(&session, 2, 1).unwrap();
    assert_eq!(next.base, 1);
    drop(next);
    assert_eq!(hub.lock().pending, 0);
    assert!(!session.lane.is_failed());
}

#[test]
fn opcua_handle_exhaustion_cannot_wrap_or_recycle_an_abandoned_range() {
    let session = session();
    let hub = &session.pump;
    let first = hub
        .reserve(&session, usize::try_from(u32::MAX).unwrap(), 1)
        .unwrap();
    assert_eq!(first.base, 0);
    drop(first);
    let error = hub.reserve(&session, 1, 1).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    assert!(error.to_string().contains("client handle range exhausted"));
    assert_eq!(hub.lock().allocated, u32::MAX);
    assert_eq!(hub.lock().pending, 0);
}

#[test]
fn opcua_duplicate_server_ids_are_refused_during_setup_delivery_and_deletion() {
    let session = session();
    let hub = &session.pump;
    let mut first = hub.reserve(&session, 1, 2).unwrap();
    first.created(8).unwrap();
    let duplicate = || {
        let mut next = hub.reserve(&session, 1, 2).unwrap();
        assert_eq!(
            next.created(8).unwrap_err().kind(),
            ErrorKind::MalformedData
        );
    };
    duplicate();
    let receiver = install(first, 8).unwrap();
    duplicate();
    assert!(hub.lock().routes.contains_key(&8));
    hub.remove(8, Some(ErrorKind::Timeout));
    duplicate();
    hub.remove(8, None);
    assert_eq!(receiver.end_reason(), Some(ErrorKind::Timeout));
    assert!(hub.lock().deleting.contains(&8));
}

#[test]
fn opcua_abandoned_create_retires_only_a_session_with_an_unknown_server_id() {
    let session = session();
    let hub = &session.pump;
    let mut live = hub.reserve(&session, 1, 3).unwrap();
    live.transmitted.store(true, Ordering::Release);
    live.created(8).unwrap();
    let mut receiver = install(live, 8).unwrap();
    let mut known = hub.reserve(&session, 1, 3).unwrap();
    known.transmitted.store(true, Ordering::Release);
    known.created(9).unwrap();
    drop(known);
    assert!(hub.lock().deleting.contains(&9));
    assert!(!hub.lock().creating.contains(&9));
    assert!(!session.lane.is_failed());
    let unknown = hub.reserve(&session, 1, 3).unwrap();
    unknown.transmitted.store(true, Ordering::Release);
    drop(unknown);
    assert_eq!(session.lane.failure_kind(), Some(ErrorKind::Disconnected));
    assert_eq!(receiver.end_reason(), Some(ErrorKind::Disconnected));
    assert!(block_on(receiver.recv()).unwrap().is_none());
    assert!(hub.lock().deleting.is_empty());
    assert!(hub.lock().routes.is_empty());
    assert_eq!(hub.lock().pending, 0);
}

#[test]
fn opcua_closed_registry_refuses_new_and_unfinished_subscriptions() {
    let session = session();
    let hub = &session.pump;
    let mut setup = hub.reserve(&session, 1, 1).unwrap();
    setup.created(8).unwrap();
    hub.terminate(None);
    assert_eq!(
        install(setup, 8).unwrap_err().kind(),
        ErrorKind::Disconnected
    );
    assert_eq!(
        hub.reserve(&session, 1, 1).err().unwrap().kind(),
        ErrorKind::Disconnected
    );
    assert!(hub.lock().creating.is_empty());
    assert!(hub.lock().deleting.is_empty());
    assert!(hub.lock().routes.is_empty());
    assert_eq!(hub.lock().pending, 0);
}
