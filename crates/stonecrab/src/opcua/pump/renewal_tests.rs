//! Order OPC UA Publish, renewal and foreground reads independently in virtual time.

use super::tests::{create, monitored, publish, request};
use super::{Service, Session, service};
use crate::opcua::codec::ExtensionBody;
use crate::opcua::frame::{Body, Frame};
use crate::opcua::generated::security_token_request_type::SecurityTokenRequestType;
use crate::opcua::responder::{
    acknowledge, activate_response, create_response, message, open_response, read_response,
};
use crate::opcua::{OpcuaAddress, OpcuaDriver};
use crate::testkit::{
    CountingWaker, FakeClock, FakeTransportFactory, FakeTransportProbe, Reaction, Script, Step,
    block_on, block_on_with, poll_once, poll_once_with,
};
use crate::{
    CancellationToken, Clock, Connection, ConnectionConfig, Deadline, Driver, LossCounters,
    PlcValue, ReadRequest, ResourceLimits, Subscription, Tag, TagId,
};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

const URI: &str =
    "opcua://fake:4840/path?security-policy=NONE&channel-lifetime-ms=400&min-channel-lifetime-ms=1";

fn reply(sequence: u32, handle: u32, token: u32, payload: Reaction) -> Step {
    let Reaction::Reply(body) = payload else {
        panic!("expected a service response");
    };
    Step::Reply(message(sequence, handle, 17, token, &body))
}

fn scripted(
    responses: impl IntoIterator<Item = Step>,
) -> (OpcuaDriver, FakeClock, FakeTransportFactory) {
    // A 400 ms channel token is due at 300 ms. Publish waits up to 500 ms.
    let mut script = vec![
        Step::Reply(acknowledge(65535, 65535, 0, 0)),
        Step::Reply(open_response(41, 1, 17, 29, 400, 0)),
        Step::Reply(message(42, 2, 17, 29, &create_response(2, 120_000.0, 0))),
        Step::Reply(message(43, 3, 17, 29, &activate_response(3, 0))),
        reply(44, 4, 29, create(4, 50.0)),
        reply(45, 5, 29, monitored(5, &[0, 0])),
    ];
    script.extend(responses);
    let clock = FakeClock::default();
    let factory = FakeTransportFactory::new(clock.clone());
    factory.push_script(Script::strict(script));
    let driver = OpcuaDriver::new()
        .with_clock(Arc::new(clock.clone()))
        .with_transport_factory(Arc::new(factory.clone()));
    (driver, clock, factory)
}

fn start(
    responses: impl IntoIterator<Item = Step>,
) -> (Arc<Session>, FakeClock, FakeTransportProbe, Subscription) {
    let (driver, clock, factory) = scripted(responses);
    let config = driver.parse_config(URI).unwrap();
    let session = Arc::new(
        block_on(driver.open_session(
            &config,
            Deadline::after(clock.now(), Duration::from_secs(1)).unwrap(),
            &CancellationToken::new(),
        ))
        .unwrap(),
    );
    let subscription = block_on(super::subscribe(
        Arc::clone(&session),
        Arc::new(clock.clone()),
        &config,
        request(2),
    ))
    .unwrap();
    let probe = factory.probes().pop().unwrap();
    assert_eq!(probe.sent().len(), 6);
    (session, clock, probe, subscription)
}

fn assert_publish_then_renew(probe: &FakeTransportProbe) {
    let sent = probe.sent();
    let [_, _, _, _, _, _, publish, renew] = sent.as_slice() else {
        panic!("expected exactly one Publish and one renewal");
    };
    let Body::Message(chunk) = Frame::parse(publish).unwrap().body else {
        panic!("expected Publish message");
    };
    let Service::PublishRequest { request_header, .. } =
        service::decode_service(&chunk.body).unwrap()
    else {
        panic!("expected Publish");
    };
    assert_eq!(request_header.request_handle, 6);
    assert_eq!(request_header.timeout_hint, 500);
    assert_eq!(chunk.token_id, 29);
    let Body::Open(chunk) = Frame::parse(renew).unwrap().body else {
        panic!("expected renewal");
    };
    let Service::OpenSecureChannelRequest {
        request_type,
        request_header,
        ..
    } = service::decode_service(&chunk.body).unwrap()
    else {
        panic!("expected OpenSecureChannel");
    };
    assert_eq!(
        request_type,
        SecurityTokenRequestType::SecurityTokenRequestTypeRenew
    );
    assert_eq!(request_header.request_handle, 7);
    assert_eq!(request_header.timeout_hint, 200);
}

#[test]
fn opcua_publish_renews_once_and_delivers_in_either_wire_order() {
    for publish_first in [false, true] {
        let (first, second) = if publish_first {
            (
                reply(46, 6, 29, publish(6)),
                Step::Reply(open_response(47, 7, 17, 30, 400, 0)),
            )
        } else {
            (
                Step::Reply(open_response(46, 7, 17, 30, 400, 0)),
                reply(47, 6, 30, publish(6)),
            )
        };
        let (session, clock, probe, mut stream) = start([
            Step::Delay(Duration::from_millis(310)),
            first,
            Step::Delay(Duration::from_millis(20)),
            second,
        ]);
        let start = clock.now();
        let wakes = CountingWaker::new();
        let waker = wakes.waker();
        let mut receive = stream.recv();
        assert!(poll_once_with(&mut receive, &waker).is_pending());
        assert_eq!(probe.sent().len(), 7);
        let before = wakes.count();
        assert_eq!(
            clock.advance_to_next_sleeper(),
            start.checked_add(Duration::from_millis(300))
        );
        assert!(
            wakes.count() > before,
            "renewal timer must wake the receiver"
        );
        // Reserving the renewal interrupts Publish's receive. Polling the shared
        // lane again yields the wire to OPN without abandoning Publish.
        let before = wakes.count();
        assert!(poll_once_with(&mut receive, &waker).is_pending());
        assert!(
            wakes.count() > before,
            "the wire handoff must wake the pump"
        );
        assert!(poll_once_with(&mut receive, &waker).is_pending());
        assert_publish_then_renew(&probe);
        assert_eq!(
            clock.advance_to_next_sleeper(),
            start.checked_add(Duration::from_millis(310))
        );
        let before = wakes.count();
        assert!(poll_once_with(&mut receive, &waker).is_pending());
        assert!(
            wakes.count() > before,
            "the first reply must wake the peer request"
        );
        assert!(poll_once_with(&mut receive, &waker).is_pending());
        let before = wakes.count();
        assert_eq!(
            clock.advance_to_next_sleeper(),
            start.checked_add(Duration::from_millis(330))
        );
        assert!(wakes.count() > before);
        let Poll::Ready(Ok(Some(item))) = poll_once_with(&mut receive, &waker) else {
            panic!("expected the original Publish to complete after both responses");
        };
        assert_eq!(item.tag().as_str(), "tag1");
        assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::U32(42));
        assert_eq!(
            session.lane.next_renewal(),
            start.checked_add(Duration::from_millis(600))
        );
        assert!(!session.lane.is_failed());
        assert_publish_then_renew(&probe);
        assert_eq!(clock.sleeper_count(), 0);
    }
}

#[test]
fn opcua_publish_finishing_early_cancels_its_renewal_timer() {
    let (session, clock, probe, mut stream) = start([
        Step::Delay(Duration::from_millis(299)),
        reply(46, 6, 29, publish(6)),
    ]);
    let start = clock.now();
    let item = block_on_with(&clock, stream.recv()).unwrap().unwrap();
    assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::U32(42));
    assert_eq!(
        clock.now().duration_since(start),
        Duration::from_millis(299)
    );
    assert_eq!(
        session.lane.next_renewal(),
        start.checked_add(Duration::from_millis(300))
    );
    assert_eq!(clock.sleeper_count(), 0);
    assert_eq!(probe.sent().len(), 7);
}

fn foreground(
    responses: impl IntoIterator<Item = Step>,
) -> (
    Box<dyn Connection>,
    FakeClock,
    FakeTransportProbe,
    Subscription,
) {
    let (driver, clock, factory) = scripted(responses);
    let parsed = driver.parse_config(URI).unwrap();
    let limits = ResourceLimits::builder()
        .max_pending_requests(2)
        .max_queued_events(1)
        .build()
        .unwrap();
    let config = ConnectionConfig::builder(parsed.scheme(), parsed.endpoint().clone())
        .timeouts(*parsed.timeouts())
        .limits(limits)
        .driver_options(Arc::clone(parsed.driver_options().unwrap()))
        .build()
        .unwrap();
    let connection = block_on(driver.connect(config)).unwrap();
    let mut stream = block_on(connection.subscribe(request(2))).unwrap();
    let probe = factory.probes().pop().unwrap();
    // Leave a Publish holding the receive lease without a consumer polling it.
    let mut abandoned = stream.recv();
    assert!(poll_once(&mut abandoned).is_pending());
    drop(abandoned);
    assert_eq!(probe.sent().len(), 7);
    (connection, clock, probe, stream)
}

fn read_with_suspended_receiver(
    connection: &dyn Connection,
    clock: &FakeClock,
    probe: &FakeTransportProbe,
) {
    let tag = Tag::new(
        TagId::new("foreground").unwrap(),
        Arc::new(OpcuaAddress::parse("ns=1;i=77;DINT").unwrap()),
    );
    let request = ReadRequest::builder(connection.limits())
        .tag(tag)
        .build()
        .unwrap();
    let mut read = connection.read(request);
    let wakes = CountingWaker::new();
    // The first poll interrupts the receiver and drives the shared Publish.
    assert!(poll_once_with(&mut read, &wakes.waker()).is_pending());
    assert!(wakes.count() > 0);
    assert!(poll_once_with(&mut read, &wakes.waker()).is_pending());
    let sent = probe.sent();
    let [_, _, _, _, _, _, publish, read_frame] = sent.as_slice() else {
        panic!("expected one Publish and one Read");
    };
    let Body::Message(publish) = Frame::parse(publish).unwrap().body else {
        panic!("expected a Publish message");
    };
    assert!(matches!(
        service::decode_service(&publish.body).unwrap(),
        Service::PublishRequest { .. }
    ));
    let Body::Message(chunk) = Frame::parse(read_frame).unwrap().body else {
        panic!("expected a Read message");
    };
    let Service::ReadRequest { request_header, .. } = service::decode_service(&chunk.body).unwrap()
    else {
        panic!("expected Read");
    };
    assert_eq!(request_header.request_handle, 7);
    let response = block_on_with(clock, read).unwrap();
    let item = response.items().first().unwrap();
    assert_eq!(item.tag().as_str(), "foreground");
    assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::I32(-12));
    assert_eq!(probe.sent().len(), 8);
}

#[test]
fn opcua_foreground_read_progresses_after_dropping_a_pending_recv() {
    let (connection, clock, probe, mut stream) = foreground([
        Step::Delay(Duration::from_millis(10)),
        Step::Reply(message(46, 7, 17, 29, &read_response(7, -12))),
        Step::Delay(Duration::from_millis(25)),
        reply(47, 6, 29, publish(6)),
    ]);
    let start = clock.now();
    read_with_suspended_receiver(&*connection, &clock, &probe);
    assert_eq!(clock.now().duration_since(start), Duration::from_millis(10));
    let event = block_on_with(&clock, stream.recv()).unwrap().unwrap();
    assert_eq!(clock.now().duration_since(start), Duration::from_millis(35));
    assert_eq!(event.tag().as_str(), "tag1");
    assert_eq!(event.outcome().as_ref().unwrap(), &PlcValue::U32(42));
    assert_eq!(probe.sent().len(), 8, "the first Publish was still pending");
    assert_eq!(clock.sleeper_count(), 0);
}

fn two_changes() -> Step {
    let Reaction::Reply(body) = publish(6) else {
        panic!("expected Publish response");
    };
    let mut reply = service::decode_service(&body).unwrap();
    let Service::PublishResponse {
        notification_message,
        ..
    } = &mut reply
    else {
        panic!("expected Publish response");
    };
    let data = notification_message.notification_data.as_mut().unwrap();
    let ExtensionBody::Known(change) = &mut data.first_mut().unwrap().body else {
        panic!("expected typed change");
    };
    let Service::DataChangeNotification {
        monitored_items: Some(items),
        ..
    } = change.as_mut()
    else {
        panic!("expected monitored items");
    };
    let mut extra = items.first().unwrap().clone();
    extra.client_handle = 1;
    items.push(extra);
    let body = service::encode_service(829, &reply, 4096).unwrap();
    Step::Reply(message(46, 6, 17, 29, &body))
}

#[test]
fn opcua_a_full_subscription_queue_does_not_delay_foreground_reads() {
    let (connection, clock, probe, mut stream) = foreground([
        Step::Delay(Duration::from_millis(5)),
        two_changes(),
        Step::Delay(Duration::from_millis(10)),
        Step::Reply(message(47, 7, 17, 29, &read_response(7, -12))),
    ]);
    let start = clock.now();
    // One event fills the queue and the other must wait for the consumer.
    // Both arrive before the Read response and neither is drained during Read.
    read_with_suspended_receiver(&*connection, &clock, &probe);
    assert_eq!(clock.now().duration_since(start), Duration::from_millis(15));
    for tag in ["tag1", "tag0"] {
        let event = block_on(stream.recv()).unwrap().unwrap();
        assert_eq!(event.tag().as_str(), tag);
        assert_eq!(event.outcome().as_ref().unwrap(), &PlcValue::U32(42));
        assert_eq!(
            event.sampled_at().duration_since(start),
            Duration::from_millis(5)
        );
    }
    assert_eq!(stream.loss(), LossCounters::default());
    assert_eq!(stream.end_reason(), None);
}
