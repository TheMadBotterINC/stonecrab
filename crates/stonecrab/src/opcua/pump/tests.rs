use super::*;
use crate::opcua::responder::{Device, message, response_header, service_fault};
use crate::opcua::{OpcuaAddress, OpcuaDriver};
use crate::testkit::{FakeClock, FakeTransportFactory, Reaction, Script, Step, block_on_with};
use crate::{Driver, PlcValue, QueuePolicy, ResourceLimits, SubscriptionKind, Tag};
use std::sync::atomic::{AtomicUsize, Ordering};

const URI: &str = "opcua://fake:4840/path?security-policy=NONE";

struct Rig {
    session: Arc<Session>,
    config: ConnectionConfig,
    clock: FakeClock,
    calls: Arc<AtomicUsize>,
}

impl Rig {
    fn new(mut handler: impl FnMut(Service) -> Reaction + Send + 'static) -> Self {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        let mut base = Device::default().reactor();
        let mut seq = 43_u32;
        factory.push_script(Script::strict(vec![Step::react(move |wire| {
            if !wire.starts_with(b"MSG") {
                return base(wire);
            }
            let request = service::decode_service(wire.get(24..).unwrap()).unwrap();
            if matches!(
                request,
                Service::CreateSessionRequest { .. } | Service::ActivateSessionRequest { .. }
            ) {
                return base(wire);
            }
            let id = u32::from_le_bytes(wire.get(20..24).unwrap().try_into().unwrap());
            seen.fetch_add(1, Ordering::Relaxed);
            match handler(request) {
                Reaction::Reply(body) => {
                    seq = seq.checked_add(1).unwrap();
                    Reaction::Reply(message(seq, id, 17, 29, &body))
                }
                other @ (Reaction::Silence | Reaction::Close | Reaction::ReplyThenClose(_)) => {
                    other
                }
            }
        })]));
        let driver = OpcuaDriver::new()
            .with_clock(Arc::new(clock.clone()))
            .with_transport_factory(Arc::new(factory));
        let config = driver.parse_config(URI).unwrap();
        let session = block_on_with(
            &clock,
            driver.open_session(
                &config,
                Deadline::after(clock.now(), Duration::from_secs(1)).unwrap(),
                &CancellationToken::new(),
            ),
        )
        .unwrap();
        Self {
            session: Arc::new(session),
            config,
            clock,
            calls,
        }
    }

    fn start(&self, request: SubscribeRequest) -> Result<Subscription> {
        block_on_with(
            &self.clock,
            subscribe(
                Arc::clone(&self.session),
                Arc::new(self.clock.clone()),
                &self.config,
                request,
            ),
        )
    }
}

fn builder(count: usize) -> crate::SubscribeRequestBuilder {
    let mut builder = SubscribeRequest::builder(
        ResourceLimits::builder().build().unwrap(),
        SubscriptionKind::ChangeOfState,
        QueuePolicy::Backpressure,
    );
    for i in 0..count {
        builder = builder.tag(Tag::new(
            TagId::new(&format!("tag{i}")).unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=42;UDINT").unwrap()),
        ));
    }
    builder
}

pub(super) fn request(count: usize) -> SubscribeRequest {
    builder(count).build().unwrap()
}

// Independent little-endian bodies exercise admission, correlation and decoding.
pub(super) fn create(handle: u32, interval: f64) -> Reaction {
    Reaction::Reply(
        [
            vec![1, 0, 0x16, 3],
            response_header(handle, 0),
            9_u32.to_le_bytes().to_vec(),
            interval.to_le_bytes().to_vec(),
            12000_u32.to_le_bytes().to_vec(),
            5_u32.to_le_bytes().to_vec(),
        ]
        .concat(),
    )
}

pub(super) fn monitored(handle: u32, statuses: &[u32]) -> Reaction {
    let mut body = [
        vec![1, 0, 0xf2, 2],
        response_header(handle, 0),
        i32::try_from(statuses.len())
            .unwrap()
            .to_le_bytes()
            .to_vec(),
    ]
    .concat();
    for &status in statuses {
        body.extend(status.to_le_bytes());
        body.extend(17_u32.to_le_bytes());
        body.extend(50_f64.to_le_bytes());
        body.extend(1_u32.to_le_bytes());
        body.extend([0; 3]);
    }
    body.extend((-1_i32).to_le_bytes());
    Reaction::Reply(body)
}

fn deletion(handle: u32, ids: Option<Vec<u32>>) -> Reaction {
    assert_eq!(ids.unwrap(), [9]);
    Reaction::Reply(
        [
            vec![1, 0, 0x52, 3],
            response_header(handle, 0),
            1_i32.to_le_bytes().to_vec(),
            0_u32.to_le_bytes().to_vec(),
            (-1_i32).to_le_bytes().to_vec(),
        ]
        .concat(),
    )
}

pub(super) fn publish(handle: u32) -> Reaction {
    // Advertise sequences 3 and 4, deliver only 4, for the second client handle.
    let mut body = [vec![1, 0, 0x3d, 3], response_header(handle, 0)].concat();
    for value in [9_u32, 2, 3, 4] {
        body.extend(value.to_le_bytes());
    }
    body.push(0);
    body.extend(4_u32.to_le_bytes());
    body.extend(12_i64.to_le_bytes());
    body.extend(1_i32.to_le_bytes());
    body.extend([1, 0, 0x2b, 3, 1]);
    body.extend(18_i32.to_le_bytes());
    body.extend(1_i32.to_le_bytes());
    body.extend(2_u32.to_le_bytes());
    body.extend([1, 7]);
    body.extend(42_u32.to_le_bytes());
    body.extend((-1_i32).to_le_bytes());
    body.extend(0_i32.to_le_bytes());
    body.extend((-1_i32).to_le_bytes());
    Reaction::Reply(body)
}

#[test]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the scripted peer rejects all other generated services"
)]
// covers: OPCUA-LIFE-TIMEOUTS / OPCUA-DIV-PUBLISH-ACK
fn opcua_only_received_sequence_numbers_are_acknowledged() {
    let rig = Rig::new(|service| match service {
        Service::CreateSubscriptionRequest { request_header, .. } => {
            create(request_header.request_handle, 50.0)
        }
        Service::CreateMonitoredItemsRequest {
            request_header,
            items_to_create,
            ..
        } => {
            let nodes = items_to_create.unwrap();
            assert_eq!(nodes.len(), 2);
            for node in nodes {
                assert_eq!(
                    node.requested_parameters.sampling_interval.to_bits(),
                    50_f64.to_bits()
                );
            }
            monitored(request_header.request_handle, &[0x8034_0000, 0])
        }
        Service::PublishRequest {
            request_header,
            subscription_acknowledgements,
        } => {
            assert_eq!(request_header.timeout_hint, 500);
            if let Some(acks) = subscription_acknowledgements {
                assert_eq!(
                    acks,
                    vec![SubscriptionAcknowledgement {
                        subscription_id: 9,
                        sequence_number: 4
                    }]
                );
                Reaction::Close
            } else {
                publish(request_header.request_handle)
            }
        }
        _ => panic!("unexpected service"),
    });
    let mut stream = rig.start(request(2)).unwrap();
    assert_eq!(rig.calls.load(Ordering::Relaxed), 2);
    let refused = stream.refused().get(&TagId::new("tag0").unwrap()).unwrap();
    assert_eq!(refused.kind(), ErrorKind::NotFound);
    assert_eq!(refused.status().unwrap().code(), 0x8034_0000);
    let item = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
    assert_eq!(item.tag().as_str(), "tag1");
    assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::U32(42));
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::Disconnected));
    assert_eq!(rig.calls.load(Ordering::Relaxed), 4);
}

#[test]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the scripted peer rejects all other generated services"
)]
fn opcua_all_refused_monitored_items_do_not_start_publish() {
    let rig = Rig::new(|service| match service {
        Service::CreateSubscriptionRequest { request_header, .. } => {
            create(request_header.request_handle, 1000.0)
        }
        Service::CreateMonitoredItemsRequest { request_header, .. } => {
            monitored(request_header.request_handle, &[0x801F_0000])
        }
        Service::DeleteSubscriptionsRequest {
            request_header,
            subscription_ids,
        } => deletion(request_header.request_handle, subscription_ids),
        _ => panic!("no accepted items"),
    });
    let mut stream = rig.start(request(1)).unwrap();
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
    assert_eq!(stream.refused().len(), 1);
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), None);
}

#[test]
fn opcua_subscription_setup_honors_configuration_limits_and_device_failure() {
    let mut rig = Rig::new(|service| {
        let Service::CreateSubscriptionRequest { request_header, .. } = service else {
            panic!("setup stopped")
        };
        Reaction::Reply(service_fault(request_header.request_handle, 0x8001_0000))
    });
    assert_eq!(
        rig.start(request(1)).unwrap_err().kind(),
        ErrorKind::DeviceException
    );
    rig.config = ConnectionConfig::builder("opcua", rig.config.endpoint().clone())
        .driver_options(Arc::clone(rig.config.driver_options().unwrap()))
        .limits(
            ResourceLimits::builder()
                .max_pending_requests(1)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    assert_eq!(
        rig.start(request(1)).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    rig.config = ConnectionConfig::builder("opcua", rig.config.endpoint().clone())
        .limits(
            ResourceLimits::builder()
                .max_items_per_request(1)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    assert_eq!(
        rig.start(request(2)).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(
        rig.start(request(1)).unwrap_err().kind(),
        ErrorKind::InvalidConfig
    );
    assert_eq!(rig.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn opcua_publish_setup_respects_caller_deadline_and_cancellation_before_create() {
    let rig = Rig::new(|_| panic!("no service admitted"));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let request = builder(1).cancel(cancel).build().unwrap();
    assert_eq!(rig.start(request).unwrap_err().kind(), ErrorKind::Cancelled);
    let early = Deadline::after(rig.clock.now(), Duration::from_millis(2)).unwrap();
    rig.clock.advance(Duration::from_millis(3));
    let request = builder(1).deadline(early).build().unwrap();
    assert_eq!(rig.start(request).unwrap_err().kind(), ErrorKind::Timeout);
    assert_eq!(rig.calls.load(Ordering::Relaxed), 0);
}

#[test]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the scripted peer rejects all other generated services"
)]
fn opcua_a_revised_interval_preserves_explicit_and_fastest_sampling() {
    let rig = Rig::new(|service| match service {
        Service::CreateSubscriptionRequest {
            request_header,
            requested_publishing_interval,
            ..
        } => {
            assert_eq!(requested_publishing_interval.to_bits(), 100_f64.to_bits());
            create(request_header.request_handle, 50.0)
        }
        Service::CreateMonitoredItemsRequest {
            request_header,
            items_to_create,
            ..
        } => {
            let intervals: Vec<_> = items_to_create
                .unwrap()
                .into_iter()
                .map(|node| node.requested_parameters.sampling_interval.to_bits())
                .collect();
            assert_eq!(
                intervals,
                [50_f64.to_bits(), 100_f64.to_bits(), 0_f64.to_bits()]
            );
            Reaction::Reply(service_fault(request_header.request_handle, 0x8001_0000))
        }
        Service::DeleteSubscriptionsRequest {
            request_header,
            subscription_ids,
        } => deletion(request_header.request_handle, subscription_ids),
        _ => panic!("no publish after a setup failure"),
    });
    let mut request = builder(1);
    for (name, options) in [
        (
            "explicit",
            crate::SubscribeOptions::default().with_sampling_interval(Duration::from_millis(100)),
        ),
        (
            "fastest",
            crate::SubscribeOptions::default().with_server_queue_size(2),
        ),
    ] {
        request = request.tag_with_options(
            Tag::new(
                TagId::new(name).unwrap(),
                Arc::new(OpcuaAddress::parse("ns=1;i=43").unwrap()),
            ),
            options,
        );
    }
    assert_eq!(
        rig.start(request.build().unwrap()).unwrap_err().kind(),
        ErrorKind::DeviceException
    );
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the scripted peer rejects all other generated services"
)]
fn active(mut respond: impl FnMut(Service) -> Reaction + Send + 'static) -> (Rig, Subscription) {
    let rig = Rig::new(move |service| match service {
        Service::CreateSubscriptionRequest { request_header, .. } => {
            create(request_header.request_handle, 50.0)
        }
        Service::CreateMonitoredItemsRequest { request_header, .. } => {
            monitored(request_header.request_handle, &[0, 0])
        }
        other => respond(other),
    });
    let stream = rig.start(request(2)).unwrap();
    (rig, stream)
}

#[test]
fn opcua_publish_service_faults_end_the_stream_without_breaking_the_lane() {
    for (status, kind) in [
        (0x8078_0000, ErrorKind::Backpressure),
        (0x8028_0000, ErrorKind::DeviceException),
        (0x8001_0000, ErrorKind::DeviceException),
    ] {
        let (rig, mut stream) = active(move |service| {
            let Service::PublishRequest { request_header, .. } = service else {
                let Service::DeleteSubscriptionsRequest { request_header, .. } = service else {
                    panic!("unexpected request");
                };
                // The peer can have expired the subscription before cleanup.
                return Reaction::Reply(service_fault(request_header.request_handle, 0x8028_0000));
            };
            Reaction::Reply(service_fault(request_header.request_handle, status))
        });
        assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
        assert_eq!(stream.end_reason(), Some(kind));
        block_on_with(&rig.clock, stream.unsubscribe_and_wait()).unwrap();
        assert!(!rig.session.lane.is_failed());
        assert_eq!(rig.calls.load(Ordering::Relaxed), 4);
    }
}

#[test]
fn opcua_publish_outstanding_requests_are_bounded_even_after_receive_cancellation() {
    let (rig, mut stream) = active(|service| {
        assert!(matches!(service, Service::PublishRequest { .. }));
        Reaction::Silence
    });
    for _ in 0..8 {
        assert!(crate::testkit::poll_once(&mut stream.recv()).is_pending());
        assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
    }
    let start = rig.clock.now();
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::Timeout));
    assert_eq!(
        rig.clock.now().duration_since(start),
        Duration::from_millis(500)
    );
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
}

#[test]
fn opcua_session_expiry_ends_the_stream_without_a_publish() {
    let (rig, mut stream) = active(|_| panic!("expired Session"));
    rig.clock.advance(rig.session.revised_timeout);
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::Disconnected));
    assert_eq!(rig.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn opcua_cleanup_returns_the_failure_when_the_peer_does_not_acknowledge_delete() {
    let (rig, stream) = active(|service| {
        assert!(matches!(
            service,
            Service::DeleteSubscriptionsRequest { .. }
        ));
        Reaction::Close
    });
    let err = block_on_with(&rig.clock, stream.unsubscribe_and_wait()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Disconnected);
    assert!(rig.session.lane.is_failed());
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
}

#[test]
fn opcua_a_contended_pump_reschedules_cleanup_without_sending_twice() {
    let (rig, stream) = active(|service| {
        let Service::DeleteSubscriptionsRequest {
            request_header,
            subscription_ids,
        } = service
        else {
            panic!("unexpected request");
        };
        deletion(request_header.request_handle, subscription_ids)
    });
    let locked = rig.session.pump.engine.try_lock().unwrap();
    let mut cleanup = Box::pin(stream.unsubscribe_and_wait());
    let wake = crate::testkit::CountingWaker::new();
    assert!(crate::testkit::poll_once_with(&mut cleanup, &wake.waker()).is_pending());
    assert!(wake.count() > 0);
    assert_eq!(rig.calls.load(Ordering::Relaxed), 2);
    drop(locked);
    block_on_with(&rig.clock, cleanup).unwrap();
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
}

#[test]
fn opcua_dropping_create_before_its_reply_retires_the_session_and_notifies_watchers() {
    use crate::{Connection, ConnectionState};
    let rig = Rig::new(|service| {
        assert!(matches!(service, Service::CreateSubscriptionRequest { .. }));
        Reaction::Silence
    });
    let session = Arc::into_inner(rig.session).unwrap();
    let connection = crate::opcua::connection::OpcuaConnection::new(
        session,
        OpcuaDriver::new(),
        rig.config,
        Arc::new(rig.clock.clone()),
    );
    let watch = connection.watch_state();
    let mut admission = connection.subscribe(request(1));
    assert!(crate::testkit::poll_once(&mut admission).is_pending());
    assert_eq!(watch.current(), ConnectionState::Connected);
    assert_eq!(rig.calls.load(Ordering::Relaxed), 1);
    drop(admission);
    assert!(matches!(
        watch.current(),
        ConnectionState::Reconnecting { attempt: 1, .. }
    ));
    assert!(connection.current().lane.is_failed());
    assert_eq!(rig.calls.load(Ordering::Relaxed), 1);
}

#[test]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the scripted peer rejects all other generated services"
)]
fn opcua_dropping_pending_monitored_items_leaves_one_resumable_delete() {
    let rig = Rig::new(|service| match service {
        Service::CreateSubscriptionRequest { request_header, .. } => {
            create(request_header.request_handle, 50.0)
        }
        Service::CreateMonitoredItemsRequest { .. } => Reaction::Silence,
        Service::DeleteSubscriptionsRequest {
            request_header,
            subscription_ids,
        } => deletion(request_header.request_handle, subscription_ids),
        _ => panic!("unexpected request"),
    });
    let mut setup = Box::pin(subscribe(
        Arc::clone(&rig.session),
        Arc::new(rig.clock.clone()),
        &rig.config,
        request(2),
    ));
    assert!(crate::testkit::poll_once(&mut setup).is_pending());
    assert_eq!(rig.calls.load(Ordering::Relaxed), 2);
    drop(setup);
    assert!(rig.session.pump.lock().deleting.contains(&9));
    let deadline = Deadline::after(rig.clock.now(), Duration::from_secs(1)).unwrap();
    for _ in 0..2 {
        block_on_with(
            &rig.clock,
            rig.session
                .flush_deletes(deadline, &CancellationToken::new()),
        )
        .unwrap();
    }
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
    assert!(rig.session.pump.lock().deleting.is_empty());
    assert!(!rig.session.lane.is_failed());
}

fn cyclic_request(period: Duration, queue: QueuePolicy) -> SubscribeRequest {
    let mut builder = SubscribeRequest::builder(
        ResourceLimits::builder().build().unwrap(),
        SubscriptionKind::Cyclic(period),
        queue,
    );
    for id in ["first", "second"] {
        builder = builder.tag(Tag::new(
            TagId::new(id).unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=42;UDINT").unwrap()),
        ));
    }
    builder.build().unwrap()
}

#[test]
fn opcua_event_preflight_rejects_missing_fields_and_indexed_sources_before_setup() {
    let rig = Rig::new(|_| panic!("invalid sources must not create a subscription"));
    for address in ["ns=2;s=source", "ns=2;s=source[1..2]|Severity=1"] {
        let request = SubscribeRequest::builder(
            *rig.config.limits(),
            SubscriptionKind::Event,
            QueuePolicy::Backpressure,
        )
        .tag(Tag::new(
            TagId::new("alarm").unwrap(),
            Arc::new(OpcuaAddress::parse(address).unwrap()),
        ))
        .build()
        .unwrap();
        assert_eq!(
            rig.start(request).unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
    }
    assert!(rig.session.pump.lock().routes.is_empty());
    assert_eq!(rig.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn opcua_cyclic_overflow_and_queue_budget_mismatch_fail_before_io() {
    let mut rig = Rig::new(|_| panic!("admission must be local"));
    let invalid = cyclic_request(Duration::MAX, QueuePolicy::Backpressure);
    assert_eq!(
        rig.start(invalid).unwrap_err().kind(),
        ErrorKind::InvalidConfig
    );
    rig.config = ConnectionConfig::builder("opcua", rig.config.endpoint().clone())
        .driver_options(Arc::clone(rig.config.driver_options().unwrap()))
        .limits(
            ResourceLimits::builder()
                .max_queued_events(1)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    let oversized = cyclic_request(Duration::from_millis(25), QueuePolicy::CoalesceLatest);
    assert_eq!(
        rig.start(oversized).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(rig.calls.load(Ordering::Relaxed), 0);
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only subscription setup and Publish may be sent by these receivers"
)]
fn cyclic_peer(mut response: impl FnMut(u32) -> Reaction + Send + 'static) -> Rig {
    Rig::new(move |service| match service {
        Service::CreateSubscriptionRequest {
            request_header,
            requested_publishing_interval,
            ..
        } => {
            assert_eq!(requested_publishing_interval.to_bits(), 25_f64.to_bits());
            create(request_header.request_handle, 100.0)
        }
        Service::CreateMonitoredItemsRequest {
            request_header,
            items_to_create,
            ..
        } => {
            for item in items_to_create.unwrap() {
                assert_eq!(
                    item.requested_parameters.sampling_interval.to_bits(),
                    100_f64.to_bits()
                );
            }
            monitored(request_header.request_handle, &[0, 0])
        }
        Service::PublishRequest { request_header, .. } => response(request_header.request_handle),
        _ => panic!("unexpected request"),
    })
}

#[test]
// covers: OPCUA-OP-SUBSCRIBE-CYCLIC
fn opcua_cyclic_tags_re_report_the_last_value_every_interval() {
    let rig = cyclic_peer(|handle| {
        if handle == 6 {
            publish(handle)
        } else {
            Reaction::Silence
        }
    });
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    let sample = rig.clock.now();
    for tick in 1..=4 {
        let event = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
        assert_eq!(event.tag().as_str(), "second");
        assert_eq!(event.outcome().as_ref().unwrap(), &PlcValue::U32(42));
        assert_eq!(event.sampled_at(), sample);
        assert_eq!(
            rig.clock.now().duration_since(sample),
            period.saturating_mul(tick)
        );
    }
    assert_eq!(rig.calls.load(Ordering::Relaxed), 4);
    assert_eq!(stream.loss(), crate::LossCounters::default());
}

#[test]
fn opcua_cyclic_tag_with_no_value_yet_is_not_reported() {
    use crate::testkit::poll_once;
    let rig = cyclic_peer(|_| Reaction::Silence);
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    let mut recv = stream.recv();
    for _ in 0..4 {
        assert!(poll_once(&mut recv).is_pending());
        rig.clock.advance(period);
    }
    assert!(poll_once(&mut recv).is_pending());
    drop(recv);
    assert_eq!(stream.loss(), crate::LossCounters::default());
    assert_eq!(rig.calls.load(Ordering::Relaxed), 3);
}

#[test]
// covers: OPCUA-SUB-CYCLIC-EMIT
fn opcua_cyclic_emission_survives_a_failing_consumer() {
    use crate::testkit::poll_once;
    let rig = cyclic_peer(|handle| {
        if handle == 6 {
            publish(handle)
        } else {
            Reaction::Silence
        }
    });
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    let start = rig.clock.now();
    let mut recv = stream.recv();
    assert!(poll_once(&mut recv).is_pending());
    let waiting = rig.clock.sleeper_count();
    drop(recv);
    assert_eq!(rig.clock.sleeper_count().checked_add(1), Some(waiting));
    let event = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
    assert_eq!(event.sampled_at(), start);
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(event);
        panic!("downstream processing failed");
    }));
    assert!(failed.is_err());
    assert_eq!(rig.clock.now().duration_since(start), period);
    rig.clock.advance(Duration::from_millis(82));
    let before = rig.clock.now();
    let next = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
    assert_eq!(next.sampled_at(), start);
    assert_eq!(rig.clock.now(), before);
    assert_eq!(stream.loss().skipped, 2);
    let after = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
    assert_eq!(
        rig.clock.now().duration_since(start),
        Duration::from_millis(125)
    );
    assert_eq!(after.outcome().as_ref().unwrap(), &PlcValue::U32(42));
    assert_eq!(stream.end_reason(), None);
}

#[test]
fn opcua_cyclic_expired_publish_ends_reports_even_with_a_cached_value() {
    let rig = cyclic_peer(|handle| {
        if handle == 6 {
            publish(handle)
        } else {
            Reaction::Silence
        }
    });
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    let first = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
    assert_eq!(first.outcome().as_ref().unwrap(), &PlcValue::U32(42));
    // Ten times the revised 100 ms publishing interval elapses with the
    // second Publish pending. No old value may mask a transport timeout.
    rig.clock.advance(Duration::from_secs(1));
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::Timeout));
    assert_eq!(rig.calls.load(Ordering::Relaxed), 4);
}

#[test]
fn opcua_cyclic_concurrent_removal_stops_reports_before_sender_finishes() {
    use crate::testkit::poll_once;
    let rig = cyclic_peer(|_| panic!("no Publish after removal"));
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    // Hub::remove takes the route out under the registry lock, then finishes
    // the sender outside it. Poll at the point between those two actions.
    let route = rig.session.pump.lock().routes.remove(&9).unwrap();
    rig.clock.advance(period);
    let mut recv = stream.recv();
    assert!(poll_once(&mut recv).is_pending());
    route.sender.finish(Some(ErrorKind::Disconnected));
    assert!(block_on_with(&rig.clock, recv).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::Disconnected));
    assert_eq!(rig.calls.load(Ordering::Relaxed), 2);
}

fn reordered_changes(handle: u32) -> Reaction {
    use crate::opcua::codec::{Scalar, StatusCode, Variant};
    if handle != 6 {
        return Reaction::Silence;
    }
    let Reaction::Reply(body) = publish(handle) else {
        panic!("expected Publish")
    };
    let mut reply = service::decode_service(&body).unwrap();
    let Service::PublishResponse {
        notification_message,
        ..
    } = &mut reply
    else {
        panic!("expected Publish")
    };
    let notification = notification_message
        .notification_data
        .as_mut()
        .unwrap()
        .first_mut()
        .unwrap();
    let ExtensionBody::Known(body) = &mut notification.body else {
        panic!("expected data change")
    };
    let Service::DataChangeNotification {
        monitored_items: Some(items),
        ..
    } = body.as_mut()
    else {
        panic!("expected changes");
    };
    let mut newer = items.first().unwrap().clone();
    newer.value.value = Some(Variant::scalar(Scalar::UInt32(99)));
    newer.value.status = Some(StatusCode(0x0480));
    items.push(newer.clone());
    newer.client_handle = 1;
    newer.value.value = Some(Variant::scalar(Scalar::UInt32(7)));
    newer.value.status = None;
    items.push(newer);
    Reaction::Reply(service::encode_service(829, &reply, 4096).unwrap().to_vec())
}

#[test]
fn opcua_cyclic_coalescing_accepts_exactly_one_queue_slot_per_tag() {
    check_ordered_ticks(QueuePolicy::CoalesceLatest, 2);
}

#[test]
fn opcua_cyclic_tags_with_the_same_interval_share_a_tick_in_request_order() {
    check_ordered_ticks(QueuePolicy::Backpressure, 1);
}

fn check_ordered_ticks(queue: QueuePolicy, slots: usize) {
    let mut rig = cyclic_peer(reordered_changes);
    rig.config = ConnectionConfig::builder("opcua", rig.config.endpoint().clone())
        .driver_options(Arc::clone(rig.config.driver_options().unwrap()))
        .limits(
            ResourceLimits::builder()
                .max_queued_events(slots)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    let period = Duration::from_millis(25);
    let mut stream = rig.start(cyclic_request(period, queue)).unwrap();
    let start = rig.clock.now();
    for tick in 1..=3 {
        for (tag, value, status) in [("first", 7, 0), ("second", 99, 0x0480)] {
            let item = block_on_with(&rig.clock, stream.recv()).unwrap().unwrap();
            assert_eq!(
                rig.clock.now().duration_since(start),
                period.saturating_mul(tick)
            );
            assert_eq!(item.sampled_at(), start);
            assert_eq!(item.tag().as_str(), tag);
            assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::U32(value));
            assert_eq!(item.status().unwrap().code(), status);
        }
    }
    assert_eq!(stream.loss().server_overflow, 1);
    assert_eq!(stream.loss().coalesced, 0);
    assert_eq!(stream.loss().dropped, 0);
    assert_eq!(stream.loss().skipped, 0);
}

#[test]
fn opcua_cyclic_early_timer_failure_is_local_to_the_stream() {
    struct Early(FakeClock);
    impl Clock for Early {
        fn now(&self) -> Instant {
            self.0.now()
        }
        fn wall_now(&self) -> std::time::SystemTime {
            self.0.wall_now()
        }
        fn sleep_until(&self, _: Instant) -> crate::OpFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }
    let mut rig = cyclic_peer(|_| Reaction::Silence);
    Arc::get_mut(&mut rig.session).unwrap().clock = Arc::new(Early(rig.clock.clone()));
    let mut stream = rig
        .start(cyclic_request(
            Duration::from_millis(25),
            QueuePolicy::Backpressure,
        ))
        .unwrap();
    assert!(block_on_with(&rig.clock, stream.recv()).unwrap().is_none());
    assert_eq!(stream.end_reason(), Some(ErrorKind::InvalidConfig));
    assert!(!rig.session.lane.is_failed());
    assert!(rig.session.pump.lock().deleting.contains(&9));
}

#[test]
fn opcua_cyclic_tick_waits_for_an_in_flight_delivery_to_return_the_stream() {
    use crate::testkit::poll_once;
    let rig = cyclic_peer(|handle| {
        if handle == 6 {
            publish(handle)
        } else {
            Reaction::Silence
        }
    });
    let period = Duration::from_millis(25);
    let mut stream = rig
        .start(cyclic_request(period, QueuePolicy::Backpressure))
        .unwrap();
    let mut recv = stream.recv();
    assert!(poll_once(&mut recv).is_pending());
    let hub = &rig.session.pump;
    let mut cached = hub
        .lock()
        .routes
        .get_mut(&9)
        .unwrap()
        .stream
        .take()
        .unwrap();
    rig.clock.advance(period);
    assert!(poll_once(&mut recv).is_pending());
    let latest = std::mem::replace(&mut cached.reporting, Reporting::Changes);
    hub.lock().routes.get_mut(&9).unwrap().stream = Some(cached);
    assert!(poll_once(&mut recv).is_pending());
    hub.lock()
        .routes
        .get_mut(&9)
        .unwrap()
        .stream
        .as_mut()
        .unwrap()
        .reporting = latest;
    hub.signal.notify();
    let event = block_on_with(&rig.clock, recv).unwrap().unwrap();
    assert_eq!(event.tag().as_str(), "second");
    assert_eq!(stream.loss().skipped, 0);
}
