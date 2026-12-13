//! Order OPC UA Publish and token renewal responses independently in virtual time.

use super::tests::{create, monitored, publish, request};
use super::{Service, Session, service};
use crate::opcua::OpcuaDriver;
use crate::opcua::frame::{Body, Frame};
use crate::opcua::generated::security_token_request_type::SecurityTokenRequestType;
use crate::opcua::responder::{
    acknowledge, activate_response, create_response, message, open_response,
};
use crate::testkit::{
    CountingWaker, FakeClock, FakeTransportFactory, FakeTransportProbe, Reaction, Script, Step,
    block_on, poll_once_with,
};
use crate::{CancellationToken, Clock, Deadline, Driver, PlcValue, Subscription};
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

fn start(
    responses: impl IntoIterator<Item = Step>,
) -> (Arc<Session>, FakeClock, FakeTransportProbe, Subscription) {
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
    let item = crate::testkit::block_on_with(&clock, stream.recv())
        .unwrap()
        .unwrap();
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
