//! Public Driver/Connection contract against the scripted responder and two independent peers.
#![cfg(all(feature = "opcua", feature = "testkit"))]
#![forbid(unsafe_code)]

use stonecrab as library;
#[cfg(test)]
#[path = "support/opcua_responder.rs"]
#[expect(
    dead_code,
    clippy::redundant_pub_crate,
    reason = "visibility is shared with private unit modules; other responder constructions are used by private lane/channel/read tests"
)]
mod responder;

#[cfg(test)]
mod tests {
    use super::responder::Device;
    use std::io::Write;
    use std::sync::Arc;
    use std::time::Duration;
    use stonecrab::opcua::{OpcuaAddress, OpcuaDriver};
    use stonecrab::testkit::{
        CaseOutcome, ContractFixture, ContractSuite, FakeClock, FakeTransportFactory,
        FakeTransportProbe, FixtureAddress, Script, Step, block_on_with,
    };
    use stonecrab::{
        Clock, Connection, ConnectionState, Deadline, Driver, ErrorKind, FailureCategory,
        LossCounters, Operation, PlcValue, QueuePolicy, ReadRequest, SubscribeOptions,
        SubscribeRequest, SubscribeRequestBuilder, Subscription, SubscriptionKind,
        SubscriptionMode, Tag, TagId,
    };

    const INAPPLICABLE: [&str; 11] = [
        "an unsupported write performs no I/O",
        "a supported ping answers and changes no state",
        "a ping to a silent device yields Timeout",
        "an unsupported subscribe performs no I/O and changes no state",
        "a cyclic subscription delivers one event per tick and discloses its interval",
        "a change-of-state subscription delivers a first value and then only changes",
        "a polling driver refuses an event subscription with no I/O",
        "unsubscribing stops the polling reads",
        "closing the connection ends its subscriptions after the queued events",
        "a stalled polling read skips the ticks that came due and never bursts",
        "an unsupported browse performs no I/O and changes no state",
    ];

    // The real peers have no hooks to inject these failures on the next operation.
    // Each of these must run against the scripted responder below.
    const SCRIPTED_ONLY: [&str; 8] = [
        "an absent deadline uses the connection timeout",
        "a disconnect during a read yields Disconnected",
        "a timeout carries diagnostics naming operation, state and category",
        "a disconnect carries diagnostics naming operation, state and category",
        "a device exception carries diagnostics naming operation, state and category",
        "read retry stops after the configured maximum attempts",
        "read retry skips non-retryable kinds",
        "an unknown write outcome is never replayed",
    ];

    #[tokio::test]
    #[ignore = "needs a disposable peer from mise run interop-opcua-contract"]
    // covers: OPCUA-QUIRK-TEST-SERVER, OPCUA-CAPS, OPCUA-OP-PING
    async fn opcua_interop_contract_suite_passes_against_the_independent_server() {
        use stonecrab::testkit::CountingFactory;
        use stonecrab::transport::{SystemClock, TcpFactory};

        let port = std::env::var("STONECRAB_OPCUA_CONTRACT_PORT")
            .expect("use mise run interop-opcua-contract")
            .parse::<u16>()
            .unwrap();
        let uri = format!("opcua://127.0.0.1:{port}?security-policy=NONE&access=read-write");
        let counts = CountingFactory::new(Arc::new(TcpFactory::default()));
        let driver = OpcuaDriver::new().with_transport_factory(Arc::new(counts.clone()));
        let io = counts.clone();
        let frames = counts.clone();
        let fixture = ContractFixture::new(
            Arc::new(SystemClock::default()),
            "ns=1;s=counter;UDINT",
            "ns=1;s=missing;UDINT",
            Arc::new(FixtureAddress::new("elsewhere", None)),
            move || io.io(),
            move || u32::try_from(frames.frames()).unwrap_or(u32::MAX),
        )
        .with_browsable("ns=1;s=Interop")
        .with_writable("ns=1;s=writable/Int32;DINT", PlcValue::I32(123))
        .with_device_time();
        let report = ContractSuite::run(&driver, &uri, &fixture).await.unwrap();
        writeln!(
            std::io::stdout().lock(),
            "{uri} opened {} sockets and sent {} frames ({} bytes)\n{report}",
            counts.opens(),
            counts.frames(),
            counts.bytes()
        )
        .unwrap();
        assert!(counts.opens() > 0 && counts.frames() > 0 && counts.bytes() > 0);
        assert!(report.is_green(), "{report}");
        assert_eq!(report.cases.len(), ContractSuite::cases().len());
        assert_eq!(report.passed(), 16, "{report}");
        assert_eq!(report.skipped(), INAPPLICABLE.len() + SCRIPTED_ONLY.len());
        for name in INAPPLICABLE.into_iter().chain(SCRIPTED_ONLY) {
            assert!(
                matches!(report.outcome(name), Some(CaseOutcome::Skipped(reason)) if !reason.is_empty()),
                "{name}: {report}"
            );
        }
    }

    #[test]
    fn opcua_public_connection_contract_suite_is_green() {
        let clock = FakeClock::default();
        let device = Device::default();
        let factory = FakeTransportFactory::new(clock.clone());
        for _ in 0..128 {
            factory.push_script(Script::strict(vec![Step::react(device.reactor())]));
        }
        let driver = OpcuaDriver::new()
            .with_clock(Arc::new(clock.clone()))
            .with_transport_factory(Arc::new(factory.clone()));
        let probe = factory.clone();
        let count = device.clone();
        let timeout = device.clone();
        let disconnect = device.clone();
        let exception = device.clone();
        let unknown = device.clone();
        let fixture = ContractFixture::new(
            Arc::new(clock.clone()),
            "ns=2;i=42",
            "ns=2;i=65535",
            Arc::new(FixtureAddress::new("elsewhere", None)),
            move || {
                u64::try_from(
                    probe.opens().len()
                        + probe
                            .probes()
                            .iter()
                            .map(|probe| probe.sent().len())
                            .sum::<usize>(),
                )
                .unwrap()
            },
            move || count.reads(),
        )
        .with_browsable("ns=2;i=42")
        .with_writable("ns=2;i=42;DINT", PlcValue::I32(1))
        .with_inject_unknown_after_transmit(move || unknown.unknown_after_transmit())
        .with_inject_timeout(move || timeout.timeout())
        .with_inject_disconnect(move || disconnect.disconnect())
        .with_inject_device_exception(move || exception.exception());
        let report = block_on_with(
            &clock,
            ContractSuite::run(
                &driver,
                "opcua://fake:4840/path?security-policy=NONE&request-timeout-ms=25&access=read-write",
                &fixture,
            ),
        )
        .unwrap();
        writeln!(std::io::stdout().lock(), "{report}").unwrap();
        assert!(report.is_green(), "{report}");
        assert_eq!(report.failed(), 0, "{report}");
        let mut skipped = Vec::new();
        for (case, outcome) in &report.cases {
            if let CaseOutcome::Skipped(reason) = outcome {
                skipped.push((case.name, reason.as_str()));
            }
        }
        assert_eq!(report.passed(), 24, "{report}");

        assert_eq!(
            skipped.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            INAPPLICABLE,
            "{report}"
        );
        assert_eq!(
            report.passed() + report.skipped(),
            ContractSuite::cases().len()
        );
        assert!(skipped.iter().all(|(_, why)| !why.is_empty()), "{report}");
        assert_eq!(
            skipped
                .iter()
                .filter(|(_, why)| *why == "this case requires a polling subscription")
                .count(),
            6,
            "{report}"
        );
    }

    fn native_connection() -> (FakeClock, FakeTransportFactory, Device, Box<dyn Connection>) {
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        let device = Device::default();
        for _ in 0..2 {
            factory.push_script(Script::strict(vec![Step::react(device.reactor())]));
        }
        let driver = OpcuaDriver::new()
            .with_clock(Arc::new(clock.clone()))
            .with_transport_factory(Arc::new(factory.clone()));
        let connection = block_on_with(
            &clock,
            driver.connect(
                driver
                    .parse_config("opcua://fake:4840/path?security-policy=NONE")
                    .unwrap(),
            ),
        )
        .unwrap();
        assert_eq!(driver.capabilities().subscribe, SubscriptionMode::Native);
        assert_eq!(
            connection.capabilities().subscribe,
            SubscriptionMode::Native
        );
        (clock, factory, device, connection)
    }

    fn tag(name: &str, address: &str) -> Tag {
        Tag::new(
            TagId::new(name).unwrap(),
            Arc::new(OpcuaAddress::parse(address).unwrap()),
        )
    }

    fn monitoring(connection: &dyn Connection, kind: SubscriptionKind) -> SubscribeRequestBuilder {
        SubscribeRequest::builder(connection.limits(), kind, QueuePolicy::Backpressure)
            .tag(tag("missing", "ns=2;i=65535;DINT"))
            .tag(tag("value", "ns=2;i=42;DINT"))
    }

    fn services(factory: &FakeTransportFactory) -> Vec<u16> {
        factory
            .probes()
            .iter()
            .flat_map(FakeTransportProbe::sent)
            .filter(|frame| frame.starts_with(b"MSG"))
            .map(|frame| u16::from_le_bytes(frame.get(26..28).unwrap().try_into().unwrap()))
            .collect()
    }

    fn receive_value(clock: &FakeClock, stream: &mut Subscription) {
        let item = block_on_with(clock, stream.recv()).unwrap().unwrap();
        assert_eq!(item.tag().as_str(), "value");
        assert_eq!(item.status().unwrap().code(), 0);
        assert_eq!(item.outcome().as_ref().unwrap(), &PlcValue::I32(42));
    }

    #[test]
    // covers: OPCUA-SUB-STOP, OPCUA-QUIRK-ITEM-LOG-ONLY, OPCUA-DIV-ITEM-FAILURE
    fn opcua_public_change_of_state_reports_refusals_and_awaits_deletion() {
        let (clock, factory, device, connection) = native_connection();
        let request = monitoring(&*connection, SubscriptionKind::ChangeOfState)
            .deadline(Deadline::after(clock.now(), Duration::from_secs(1)).unwrap())
            .build()
            .unwrap();
        let mut stream = block_on_with(&clock, connection.subscribe(request)).unwrap();
        assert_eq!(stream.mode(), SubscriptionMode::Native);
        assert_eq!(stream.interval(), None);
        assert_eq!(stream.refused().len(), 1);
        let refused = stream
            .refused()
            .get(&TagId::new("missing").unwrap())
            .unwrap();
        assert_eq!(refused.kind(), ErrorKind::NotFound);
        assert_eq!(refused.status().unwrap().code(), 0x8034_0000);
        assert_eq!(services(&factory), [461, 467, 787, 751]);
        receive_value(&clock, &mut stream);
        assert_eq!(
            block_on_with(&clock, stream.unsubscribe_and_wait()).unwrap(),
            LossCounters::default()
        );
        assert_eq!(services(&factory), [461, 467, 787, 751, 826, 847]);
        assert_eq!(device.reads(), 0);
        block_on_with(&clock, connection.close()).unwrap();
    }

    #[test]
    // covers: OPCUA-OP-SUBSCRIBE-CYCLIC, OPCUA-SUB-CYCLIC-EMIT, OPCUA-DIV-NO-BACKGROUND-TASKS
    fn opcua_public_cyclic_repeats_the_only_sample_on_each_caller_driven_tick() {
        let (clock, factory, device, connection) = native_connection();
        let interval = Duration::from_millis(100);
        let request = monitoring(&*connection, SubscriptionKind::Cyclic(interval))
            .build()
            .unwrap();
        let mut stream = block_on_with(&clock, connection.subscribe(request)).unwrap();
        assert_eq!(stream.mode(), SubscriptionMode::Native);
        assert_eq!(stream.interval(), None);
        assert_eq!(stream.refused().len(), 1);
        assert_eq!(services(&factory), [461, 467, 787, 751]);
        for _ in 0..4 {
            let before = clock.now();
            receive_value(&clock, &mut stream);
            assert_eq!(clock.now().duration_since(before), interval);
        }
        assert_eq!(device.reads(), 0);
        assert_eq!(
            block_on_with(&clock, stream.unsubscribe_and_wait()).unwrap(),
            LossCounters::default()
        );
        assert_eq!(services(&factory).last(), Some(&847));
        block_on_with(&clock, connection.close()).unwrap();
    }

    fn event_request(
        connection: &dyn Connection,
        address: &str,
        names: &[&str],
    ) -> SubscribeRequest {
        let mut options = SubscribeOptions::default();
        for name in names {
            options = options.with_event_field(name).unwrap();
        }
        SubscribeRequest::builder(
            connection.limits(),
            SubscriptionKind::Event,
            QueuePolicy::Backpressure,
        )
        .tag_with_options(tag("alarm", address), options)
        .build()
        .unwrap()
    }

    #[test]
    // covers: OPCUA-OP-SUBSCRIBE-EVENT, OPCUA-SUB-EVENT-MAPPING, OPCUA-DIV-EVENT-OVERWRITE
    fn opcua_public_event_preserves_selection_order_and_each_event_in_one_publish() {
        let names = ["SourceName", "Severity"];
        for (address, options, expected) in [
            ("ns=2;i=100", names.as_slice(), names),
            (
                "ns=2;i=100|Severity=1,SourceName=1",
                &[][..],
                ["Severity", "SourceName"],
            ),
            (
                "ns=2;i=100|SourceName=1,Severity=1",
                names.as_slice(),
                names,
            ),
        ] {
            let (clock, factory, device, connection) = native_connection();
            let request = event_request(&*connection, address, options);
            let mut stream = block_on_with(&clock, connection.subscribe(request)).unwrap();
            assert_eq!(stream.mode(), SubscriptionMode::Native);
            assert!(stream.refused().is_empty());
            for severity in 1..=4 {
                let item = block_on_with(&clock, stream.recv()).unwrap().unwrap();
                assert_eq!(item.tag().as_str(), "alarm");
                assert!(item.status().is_none());
                if severity == 3 {
                    let error = item.outcome().as_ref().unwrap_err();
                    assert_eq!(error.kind(), ErrorKind::MalformedData);
                    assert!(error.status().is_none());
                    continue;
                }
                let PlcValue::Struct(event) = item.outcome().as_ref().unwrap() else {
                    panic!("expected an ordered event structure")
                };
                let fields = event
                    .fields()
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>();
                assert_eq!(fields, expected);
                assert_eq!(event.get("Severity"), Some(&PlcValue::U16(severity)));
                assert_eq!(
                    event.get("SourceName"),
                    Some(&PlcValue::String("line-a".to_owned()))
                );
            }
            assert!(stream.end_reason().is_none());
            assert_eq!(
                block_on_with(&clock, stream.unsubscribe_and_wait()).unwrap(),
                LossCounters::default()
            );
            assert_eq!(services(&factory), [461, 467, 787, 751, 826, 847]);
            assert_eq!(device.reads(), 0);
            block_on_with(&clock, connection.close()).unwrap();
        }
    }

    #[test]
    fn opcua_public_invalid_event_selections_or_expired_subscriptions_perform_no_io() {
        let (clock, factory, _, connection) = native_connection();
        let sent = || {
            factory
                .probes()
                .iter()
                .map(FakeTransportProbe::sent)
                .collect::<Vec<_>>()
        };
        let before = sent();
        for request in [
            event_request(&*connection, "ns=2;i=100", &[]),
            event_request(&*connection, "ns=2;s=source[1..2]|Severity=1", &[]),
            event_request(
                &*connection,
                "ns=2;i=100|Severity=1,SourceName=1",
                &["SourceName", "Severity"],
            ),
        ] {
            let error = block_on_with(&clock, connection.subscribe(request)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert_eq!(error.diagnostics().operation, Some(Operation::Subscribe));
            assert_eq!(
                error.diagnostics().category,
                Some(FailureCategory::Validation)
            );
            assert_eq!(connection.state(), ConnectionState::Connected);
            assert_eq!(sent(), before);
        }
        let expired = monitoring(&*connection, SubscriptionKind::ChangeOfState)
            .deadline(Deadline::at(clock.now()))
            .build()
            .unwrap();
        let error = block_on_with(&clock, connection.subscribe(expired)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Timeout);
        assert_eq!(sent(), before);
        block_on_with(&clock, connection.close()).unwrap();
    }

    #[test]
    // covers: OPCUA-OP-RECONNECT, OPCUA-DIV-RECONNECT
    fn opcua_public_lost_publish_ends_the_stream_and_a_new_subscription_reconnects() {
        let (clock, factory, device, connection) = native_connection();
        let subscribe = || {
            let request = monitoring(&*connection, SubscriptionKind::ChangeOfState)
                .build()
                .unwrap();
            block_on_with(&clock, connection.subscribe(request)).unwrap()
        };
        let mut old = subscribe();
        let watch = connection.watch_state();
        device.disconnect();
        assert!(block_on_with(&clock, old.recv()).unwrap().is_none());
        assert_eq!(old.end_reason(), Some(ErrorKind::Disconnected));
        assert!(matches!(
            watch.current(),
            ConnectionState::Reconnecting { attempt: 1, .. }
        ));
        assert_eq!(watch.current(), connection.state());
        assert_eq!(factory.opens().len(), 1);
        let mut fresh = subscribe();
        assert_eq!(factory.opens().len(), 2);
        receive_value(&clock, &mut fresh);
        drop(fresh);
        assert_eq!(services(&factory).last(), Some(&826));
        let read = ReadRequest::builder(connection.limits())
            .tag(tag("read", "ns=2;i=42"))
            .build()
            .unwrap();
        let response = block_on_with(&clock, connection.read(read)).unwrap();
        assert_eq!(response.iter_ok().count(), 1);
        assert!(services(&factory).ends_with(&[847, 631]));
        block_on_with(&clock, connection.close()).unwrap();
    }

    #[test]
    fn opcua_public_reconnect_preserves_the_contract_after_a_lost_read() {
        let (clock, factory, device, connection) = native_connection();
        let request = || {
            ReadRequest::builder(connection.limits())
                .tag(tag("value", "ns=2;i=42"))
                .build()
                .unwrap()
        };
        let subscribe = || {
            let request = monitoring(&*connection, SubscriptionKind::ChangeOfState)
                .build()
                .unwrap();
            block_on_with(&clock, connection.subscribe(request)).unwrap()
        };
        let mut old = subscribe();
        receive_value(&clock, &mut old);
        device.disconnect();
        assert_eq!(
            block_on_with(&clock, connection.read(request()))
                .unwrap_err()
                .kind(),
            ErrorKind::Disconnected
        );
        assert!(matches!(
            connection.state(),
            ConnectionState::Reconnecting { attempt: 1, .. }
        ));
        assert_eq!(factory.opens().len(), 1);
        assert!(block_on_with(&clock, old.recv()).unwrap().is_none());
        assert_eq!(old.end_reason(), Some(ErrorKind::Disconnected));
        assert_eq!(
            block_on_with(&clock, connection.read(request()))
                .unwrap()
                .iter_ok()
                .count(),
            1
        );
        assert_eq!(factory.opens().len(), 2);
        assert_eq!(connection.state(), ConnectionState::Connected);
        assert!(block_on_with(&clock, old.recv()).unwrap().is_none());
        assert_eq!(
            services(&factory).iter().filter(|&&id| id == 787).count(),
            1
        );
        let mut fresh = subscribe();
        receive_value(&clock, &mut fresh);
        block_on_with(&clock, connection.close()).unwrap();
        assert!(block_on_with(&clock, fresh.recv()).unwrap().is_none());
        assert_eq!(fresh.end_reason(), None);
    }
}
