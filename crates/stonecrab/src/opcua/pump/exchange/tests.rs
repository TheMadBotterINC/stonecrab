//! Session-wide acknowledgement and routing checks without transport I/O.

use super::*;
use crate::codec::BoundedReader;
use crate::opcua::OpcuaDataType;
use crate::opcua::codec::{
    DataValue, Depth, ExpandedNodeId, ExtensionBody, ExtensionObject, NodeId, Scalar, StatusCode,
    Variant,
};
use crate::opcua::generated::monitored_item_notification::MonitoredItemNotification;
use crate::opcua::generated::notification_message::NotificationMessage;
use crate::opcua::generated::response_header::ResponseHeader;
use crate::opcua::pump::registry::Route;
use crate::opcua::responder::response_header;
use crate::testkit::{FakeClock, block_on, poll_once};
use crate::{PlcValue, QueuePolicy, ResourceLimits, Subscription, SubscriptionSender, TagId};

fn register(hub: &Hub, id: u32, handle: u32) -> Subscription {
    let limits = ResourceLimits::builder()
        .max_queued_events(1)
        .build()
        .unwrap();
    let (sender, receiver) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
    let interval = Duration::from_millis(100);
    let stream = Stream {
        id,
        first_handle: handle,
        revised: interval,
        tags: vec![Some((TagId::new("counter").unwrap(), OpcuaDataType::DInt))],
        reporting: crate::opcua::pump::Reporting::Changes,
        last: None,
        acknowledge: None,
    };
    let route = Route {
        sender: Arc::new(sender),
        interval,
        stream: Some(stream),
    };
    assert!(hub.lock().routes.insert(id, route).is_none());
    receiver
}

fn header(status: u32) -> ResponseHeader {
    ResponseHeader::parse(
        &mut BoundedReader::new(&response_header(42, status)),
        Depth::new(),
        394,
    )
    .unwrap()
}

fn publish(id: u32, sequence: u32, changes: &[(u32, i32)]) -> Service {
    publish_with_results(id, sequence, changes, 0, None)
}

fn publish_with_results(
    id: u32,
    sequence: u32,
    changes: &[(u32, i32)],
    status: u32,
    results: Option<Vec<StatusCode>>,
) -> Service {
    let items = changes
        .iter()
        .map(|&(client_handle, value)| MonitoredItemNotification {
            client_handle,
            value: DataValue {
                value: Some(Variant::scalar(Scalar::Int32(value))),
                ..DataValue::default()
            },
        })
        .collect();
    let notification = ExtensionObject {
        type_id: ExpandedNodeId::local(NodeId::numeric(0, 811)),
        body: ExtensionBody::Known(Box::new(Service::DataChangeNotification {
            monitored_items: Some(items),
            diagnostic_infos: None,
        })),
    };
    Service::PublishResponse {
        response_header: header(status),
        subscription_id: id,
        available_sequence_numbers: Some(vec![55, 56]),
        more_notifications: false,
        notification_message: NotificationMessage {
            sequence_number: sequence,
            publish_time: 0,
            notification_data: (!changes.is_empty()).then_some(vec![notification]),
        },
        results,
        diagnostic_infos: None,
    }
}

fn delete_reply(service_code: u32, results: &[u32]) -> Service {
    Service::DeleteSubscriptionsResponse {
        response_header: header(service_code),
        results: Some(results.iter().copied().map(StatusCode).collect()),
        diagnostic_infos: None,
    }
}

fn drain(engine: &mut Engine, hub: &Hub) {
    engine.drain(hub, &mut Context::from_waker(Waker::noop()));
}

fn expect_value(receiver: &mut Subscription, value: i32, sampled: Instant) {
    let event = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(event.tag().as_str(), "counter");
    assert_eq!(event.outcome().as_ref().unwrap(), &PlcValue::I32(value));
    assert_eq!(event.sampled_at(), sampled);
}

#[test]
fn opcua_failed_acknowledgement_ends_only_the_stream_named_by_the_request() {
    let hub = Hub::default();
    let mut prior = register(&hub, 8, 35);
    let mut current = register(&hub, 9, 36);
    let mut engine = Engine {
        acknowledgements: vec![9, 8],
        ..Engine::default()
    };
    let sampled = FakeClock::default().now();
    let results = vec![StatusCode(0), StatusCode(0x807A_0000)];
    let mut reply = publish_with_results(9, 4, &[(36, 42)], 0, Some(results));
    engine.check_results(&hub, &mut reply).unwrap();
    assert_eq!(engine.acknowledgements, Vec::<u32>::new());
    assert!(hub.lock().deleting.contains(&8));
    assert_eq!(prior.end_reason(), Some(ErrorKind::DeviceException));
    assert!(block_on(prior.recv()).unwrap().is_none());
    engine.route(&hub, reply, sampled).unwrap();
    drain(&mut engine, &hub);
    expect_value(&mut current, 42, sampled);
    assert_eq!(current.end_reason(), None);
    let ack = hub
        .lock()
        .routes
        .get(&9)
        .unwrap()
        .stream
        .as_ref()
        .unwrap()
        .acknowledge;
    assert_eq!(ack, Some(4));
}

#[test]
fn opcua_rejects_malformed_ack_results_before_altering_any_route() {
    let hub = Hub::default();
    let mut receiver = register(&hub, 8, 35);
    let mut engine = Engine {
        acknowledgements: vec![8],
        ..Engine::default()
    };
    let refused = publish_with_results(8, 1, &[], 0x8001_0000, None);
    for (mut reply, kind, detail) in [
        (
            delete_reply(0, &[0]),
            ErrorKind::MalformedData,
            "expected PublishResponse",
        ),
        (refused, ErrorKind::DeviceException, "0x80010000"),
        (
            publish(8, 1, &[]),
            ErrorKind::MalformedData,
            "invalid acknowledgement count",
        ),
    ] {
        let error = engine.check_results(&hub, &mut reply).unwrap_err();
        assert_eq!(error.kind(), kind);
        assert!(error.to_string().contains(detail), "{error}");
        assert!(hub.lock().deleting.is_empty());
        assert!(poll_once(&mut receiver.recv()).is_pending());
    }
}

#[test]
fn opcua_delete_accepts_an_already_removed_subscription_and_checks_every_status() {
    deleted(Ok(delete_reply(0, &[0]))).unwrap();
    deleted(Ok(delete_reply(0, &[INVALID_SUBSCRIPTION]))).unwrap();
    deleted(Ok(delete_reply(INVALID_SUBSCRIPTION, &[]))).unwrap();
    for reply in [
        delete_reply(0, &[0x801F_0000]),
        delete_reply(0x801F_0000, &[0]),
    ] {
        let error = deleted(Ok(reply)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DeviceException);
        assert!(error.to_string().contains("0x801F0000"), "{error}");
    }
    for reply in [
        publish(8, 1, &[]),
        delete_reply(0, &[]),
        delete_reply(0, &[0, 0]),
    ] {
        assert_eq!(
            deleted(Ok(reply)).unwrap_err().kind(),
            ErrorKind::MalformedData
        );
    }
    let timeout = PlcError::new(ErrorKind::Timeout, "delete deadline");
    assert_eq!(
        deleted(Err(timeout)).unwrap_err().kind(),
        ErrorKind::Timeout
    );
}

#[test]
fn opcua_two_subscriptions_on_one_session_are_routed_by_subscription_id() {
    let hub = Hub::default();
    let mut slow = register(&hub, 8, 35);
    let mut fast = register(&hub, 9, 36);
    let mut engine = Engine::default();
    let sampled = FakeClock::default().now();
    engine
        .route(&hub, publish(8, 1, &[(35, 1), (35, 2)]), sampled)
        .unwrap();
    drain(&mut engine, &hub);
    assert!(engine.delivering.contains_key(&8));
    assert!(hub.lock().routes.get(&8).unwrap().stream.is_none());
    engine
        .route(&hub, publish(9, 1, &[(36, 99)]), sampled)
        .unwrap();
    drain(&mut engine, &hub);
    expect_value(&mut fast, 99, sampled);
    assert!(engine.delivering.contains_key(&8));
    let later = sampled.checked_add(Duration::from_secs(1)).unwrap();
    engine
        .route(&hub, publish(8, 2, &[(35, 3)]), later)
        .unwrap();
    expect_value(&mut slow, 1, sampled);
    drain(&mut engine, &hub);
    expect_value(&mut slow, 2, sampled);
    let (deferred, original_time) = engine.deferred.take().unwrap();
    engine.route(&hub, deferred, original_time).unwrap();
    drain(&mut engine, &hub);
    expect_value(&mut slow, 3, later);
    assert!(engine.delivering.is_empty());
    assert!(poll_once(&mut fast.recv()).is_pending());
    assert_eq!(slow.loss(), crate::LossCounters::default());
}

#[test]
fn opcua_publish_racing_setup_or_deletion_cannot_resurrect_a_route() {
    let hub = Hub::default();
    let mut engine = Engine::default();
    let now = FakeClock::default().now();
    hub.lock().creating.insert(8);
    engine.route(&hub, publish(8, 1, &[(35, 7)]), now).unwrap();
    assert!(engine.delivering.is_empty());
    hub.lock().creating.remove(&8);
    let mut receiver = register(&hub, 8, 35);
    let (reply, time) = engine.deferred.take().unwrap();
    engine.route(&hub, reply, time).unwrap();
    drain(&mut engine, &hub);
    expect_value(&mut receiver, 7, now);
    engine.route(&hub, publish(8, 2, &[]), now).unwrap();
    hub.remove(8, None);
    drain(&mut engine, &hub);
    engine.route(&hub, publish(8, 2, &[(35, 8)]), now).unwrap();
    assert!(engine.delivering.is_empty());
    assert!(hub.lock().routes.is_empty());
    assert!(hub.lock().deleting.contains(&8));
    assert!(block_on(receiver.recv()).unwrap().is_none());
    assert_eq!(receiver.end_reason(), None);
}

#[test]
fn opcua_malformed_routing_is_distinct_from_a_failed_stream_delivery() {
    let hub = Hub::default();
    let mut engine = Engine::default();
    let now = FakeClock::default().now();
    let _missing = register(&hub, 8, 35);
    hub.lock().routes.get_mut(&8).unwrap().stream = None;
    for (reply, detail) in [
        (delete_reply(0, &[0]), "expected PublishResponse"),
        (publish(77, 1, &[]), "foreign subscription id"),
        (publish(8, 1, &[]), "missing subscription state"),
    ] {
        let error = engine.route(&hub, reply, now).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MalformedData);
        assert!(error.to_string().contains(detail), "{error}");
    }
    let mut invalid = register(&hub, 9, 36);
    engine.route(&hub, publish(9, 0, &[(36, 1)]), now).unwrap();
    drain(&mut engine, &hub);
    assert_eq!(invalid.end_reason(), Some(ErrorKind::MalformedData));
    assert!(block_on(invalid.recv()).unwrap().is_none());
    assert!(hub.lock().deleting.contains(&9));
    assert!(hub.lock().routes.contains_key(&8));
    assert!(engine.delivering.is_empty());
}

#[test]
fn opcua_deferred_publish_preserves_sample_time_and_wakes_after_setup() {
    let session = super::super::registry::tests::session();
    let hub = &session.pump;
    let mut engine = Engine::default();
    let sampled = session.clock.now();
    let _other = register(hub, 9, 36);
    let mut cx = Context::from_waker(Waker::noop());
    hub.lock().creating.insert(8);
    engine
        .route(hub, publish(8, 2, &[(35, 44)]), sampled)
        .unwrap();
    engine.advance(&session, false, &mut cx).unwrap();
    assert!(engine.deferred.is_some());
    hub.lock().creating.remove(&8);
    let mut ready = register(hub, 8, 35);
    engine.advance(&session, true, &mut cx).unwrap();
    assert!(engine.publish.is_none());
    assert!(engine.deferred.is_none());
    expect_value(&mut ready, 44, sampled);
    engine.advance(&session, false, &mut cx).unwrap();
    assert!(engine.publish.is_none());
}

#[test]
fn opcua_late_publish_is_discarded_only_for_ids_known_to_that_flight() {
    let session = super::super::registry::tests::session();
    let hub = &session.pump;
    let _retired = register(hub, 8, 35);
    let mut remaining = register(hub, 9, 36);
    let mut engine = Engine::default();
    engine.start(&session).unwrap();
    hub.remove(8, None);
    assert!(hub.lock().deleting.remove(&8));
    let sampled = session.clock.now();
    engine
        .route(hub, publish(8, 1, &[(35, 7)]), sampled)
        .unwrap();
    assert!(engine.delivering.is_empty());
    engine.start(&session).unwrap();
    assert_eq!(
        engine
            .route(hub, publish(8, 2, &[]), sampled)
            .unwrap_err()
            .kind(),
        ErrorKind::MalformedData
    );
    engine
        .route(hub, publish(9, 2, &[(36, 8)]), sampled)
        .unwrap();
    drain(&mut engine, hub);
    expect_value(&mut remaining, 8, sampled);
}

#[test]
fn opcua_setup_cancelled_while_a_publish_is_deferred_cannot_fail_another_route() {
    let session = super::super::registry::tests::session();
    let hub = &session.pump;
    let mut engine = Engine::default();
    let mut cx = Context::from_waker(Waker::noop());
    let _other = register(hub, 9, 36);
    let mut setup = hub.reserve(&session, 1, 2).unwrap();
    setup.created(8).unwrap();
    engine
        .route(hub, publish(8, 1, &[(1, 3)]), session.clock.now())
        .unwrap();
    assert!(engine.deferred.is_some());
    drop(setup);
    assert!(hub.lock().deleting.remove(&8));
    engine.advance(&session, false, &mut cx).unwrap();
    assert!(engine.deferred.is_none());
    assert!(hub.lock().routes.contains_key(&9));

    // Drop the last route just before attempting the next Publish.
    hub.remove(9, None);
    engine.start(&session).unwrap();
    assert!(engine.publish.is_none());
    assert!(hub.lock().deleting.contains(&9));
    assert!(!session.lane.is_failed());
}
