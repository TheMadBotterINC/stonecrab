//! `ModbusConnection` outside the batching and retry tables: one read in flight,
//! cancellation, deadlines, the terminal states, `open` validation and tracing.
//!
//! Wire bytes are written out by hand from the MBAP layout and the V1.1b PDU examples;
//! all timing is on the fake clock (decision D21).
#![cfg(all(feature = "modbus", feature = "testkit"))]
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt;
    use std::num::NonZeroU32;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};
    use std::task::Poll;
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    use stonecrab::modbus::{
        ConnectionDefaults, ModbusAddress, ModbusConnection, ModbusOptions, ModbusTcpDriver,
    };
    use stonecrab::testkit::{
        FakeClock, FakeTransportFactory, Script, Step, block_on_with, poll_once,
    };
    use stonecrab::{
        AccessPolicy, AddressOptions, CancellationToken, Clock, Connection, ConnectionConfig,
        ConnectionState, Credentials, Deadline, Driver, Endpoint, ErrorKind, FailureCategory,
        Operation, PlcError, PlcValue, ReadRequest, ReadResponse, ResourceLimits, Result,
        RetryPolicy, Tag, TagId, Timeouts,
    };
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    fn secs(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    /// An ADU of unit 1 as it goes on the wire.
    fn adu(txn: u16, pdu: &[u8]) -> Vec<u8> {
        let length = u16::try_from(pdu.len().saturating_add(1)).expect("a short PDU");
        let mut bytes = txn.to_be_bytes().to_vec();
        bytes.extend_from_slice(&[0, 0]);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.push(1);
        bytes.extend_from_slice(pdu);
        bytes
    }

    /// The read of holding register 1.
    fn request(txn: u16) -> Vec<u8> {
        adu(txn, &[0x03, 0x00, 0x00, 0x00, 0x01])
    }

    /// The reply to it carrying `value`.
    fn reply(txn: u16, value: u16) -> Vec<u8> {
        let [high, low] = value.to_be_bytes();
        adu(txn, &[0x03, 0x02, high, low])
    }

    fn tag(id: &str, address: &str) -> Tag {
        let address = ModbusAddress::parse(address, &AddressOptions::default()).expect("address");
        Tag::new(TagId::new(id).expect("tag id"), Arc::new(address))
    }

    fn config(endpoint: Endpoint) -> ConnectionConfig {
        ConnectionConfig::builder("modbus-tcp", endpoint)
            .build()
            .expect("config")
    }

    fn fake_endpoint() -> Endpoint {
        Endpoint::Custom("fake://plc".to_owned())
    }

    struct Rig {
        clock: FakeClock,
        factory: FakeTransportFactory,
        connection: ModbusConnection,
        t0: Instant,
    }

    impl Rig {
        fn open(steps: Vec<Step>) -> Self {
            Self::with(config(fake_endpoint()), steps)
        }

        fn with(config: ConnectionConfig, steps: Vec<Step>) -> Self {
            let clock = FakeClock::default();
            let factory = FakeTransportFactory::new(clock.clone());
            factory.push_script(Script::strict(steps));
            let t0 = clock.now();
            let connection = block_on_with(
                &clock,
                ModbusConnection::open(
                    config,
                    Arc::new(factory.clone()),
                    Arc::new(clock.clone()),
                    ConnectionDefaults::default(),
                ),
            )
            .expect("open");
            Self {
                clock,
                factory,
                connection,
                t0,
            }
        }

        fn ping(&self) -> Result<()> {
            block_on_with(&self.clock, self.connection.ping())
        }

        fn request(
            &self,
            deadline: Option<Deadline>,
            token: Option<&CancellationToken>,
        ) -> ReadRequest {
            let mut builder =
                ReadRequest::builder(self.connection.limits()).tag(tag("a", "holding-register:1"));
            if let Some(deadline) = deadline {
                builder = builder.deadline(deadline);
            }
            if let Some(token) = token {
                builder = builder.cancel(token.clone());
            }
            builder.build().expect("request")
        }

        fn read(&self) -> Result<ReadResponse> {
            block_on_with(&self.clock, self.connection.read(self.request(None, None)))
        }

        fn sent(&self) -> Vec<Vec<u8>> {
            self.factory
                .probes()
                .first()
                .expect("transport was opened")
                .sent()
                .iter()
                .map(|frame| frame.to_vec())
                .collect()
        }
    }

    fn value_of(response: &ReadResponse) -> PlcValue {
        response
            .items()
            .first()
            .expect("an item")
            .outcome()
            .as_ref()
            .expect("a value")
            .clone()
    }

    fn error_of<T>(result: Result<T>) -> PlcError {
        result.err().expect("an error")
    }

    // covers: SPEC mandatory-failure-cases / F4 transmitting and awaiting
    #[test]
    fn a_second_read_while_one_is_in_flight_is_backpressure_before_any_io() {
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            Step::Expect(request(2)),
            // The reply to the dropped first read arrives only now, then the one to the next.
            Step::Reply(reply(1, 111)),
            Step::Reply(reply(2, 222)),
        ]);
        let mut first = rig.connection.read(rig.request(None, None));
        assert!(
            poll_once(&mut first).is_pending(),
            "the first read waits for its reply"
        );

        let refused = error_of(rig.read());
        assert_eq!(refused.kind(), ErrorKind::Backpressure, "a concurrent read");
        let diagnostics = refused.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Read), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Validation),
            "category"
        );
        assert_eq!(
            rig.sent(),
            vec![request(1)],
            "the refused read sent nothing"
        );

        // Dropping the first read frees the slot; the next read discards the stale reply.
        drop(first);
        let response = rig.read().expect("a read after the first was dropped");
        assert_eq!(value_of(&response), PlcValue::I16(222), "its own reply");
        assert_eq!(rig.sent(), vec![request(1), request(2)], "the wire");
        assert_eq!(rig.connection.state(), ConnectionState::Connected, "state");
    }

    // covers: SPEC mandatory-failure-cases / F4 cancellation (transmitting)
    #[test]
    fn cancel_before_flush_is_cancelled_with_nothing_sent() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::Reply(reply(1, 5))]);
        let token = CancellationToken::new();
        token.cancel();
        let error = error_of(block_on_with(
            &rig.clock,
            rig.connection.read(rig.request(None, Some(&token))),
        ));
        assert_eq!(error.kind(), ErrorKind::Cancelled, "kind");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Read), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Validation),
            "category"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
        let response = rig.read().expect("the next read");
        assert_eq!(
            value_of(&response),
            PlcValue::I16(5),
            "the connection is usable and no transaction id was spent"
        );
    }

    // covers: SPEC mandatory-failure-cases / F4 cancellation (awaiting)
    #[test]
    fn cancel_during_a_chunk_is_cancelled_and_the_next_read_succeeds_after_the_guard_resyncs() {
        let whole = reply(1, 5);
        let rest = whole.get(3..).expect("rest").to_vec();
        let prefix = whole.get(..3).expect("prefix").to_vec();
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            // Three bytes of the reply arrive, the rest three seconds later.
            Step::Reply(prefix),
            Step::Delay(secs(3)),
            Step::Reply(rest),
            Step::Expect(request(2)),
            Step::Reply(reply(2, 6)),
        ]);
        let token = CancellationToken::new();
        let mut first = rig.connection.read(rig.request(None, Some(&token)));
        assert!(
            poll_once(&mut first).is_pending(),
            "awaiting the rest of the reply"
        );
        token.cancel();
        let Poll::Ready(outcome) = poll_once(&mut first) else {
            panic!("a cancelled read resolves at once");
        };
        let error = error_of(outcome);
        assert_eq!(error.kind(), ErrorKind::Cancelled, "kind");
        assert_eq!(
            rig.sent(),
            vec![request(1)],
            "the frame had reached the wire"
        );
        assert_eq!(
            rig.connection.state(),
            ConnectionState::Connected,
            "the stream is intact"
        );
        drop(first);

        let response = rig.read().expect("the next read");
        assert_eq!(
            value_of(&response),
            PlcValue::I16(6),
            "its own reply, after the abandoned one was resynchronized away"
        );
        assert_eq!(rig.sent(), vec![request(1), request(2)], "the wire");
    }

    // covers: SPEC mandatory-failure-cases / F4 deadlines
    #[test]
    fn an_expired_request_deadline_is_timeout_without_io() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::Reply(reply(1, 5))]);
        let deadline = Deadline::at(rig.clock.now());
        let error = error_of(block_on_with(
            &rig.clock,
            rig.connection.read(rig.request(Some(deadline), None)),
        ));
        assert_eq!(error.kind(), ErrorKind::Timeout, "kind");
        assert_eq!(
            error.diagnostics().operation,
            Some(Operation::Read),
            "operation"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
        assert_eq!(rig.clock.now(), rig.t0, "no time passed");
        let response = rig.read().expect("the next read");
        assert_eq!(value_of(&response), PlcValue::I16(5), "and no id was spent");
    }

    // covers: SPEC mandatory-failure-cases / F5 explicit shutdown
    #[test]
    fn a_read_on_a_closed_connection_is_disconnected_without_io() {
        let rig = Rig::open(vec![]);
        block_on_with(&rig.clock, rig.connection.close()).expect("close");
        assert_eq!(rig.connection.state(), ConnectionState::Closed, "closed");
        let error = error_of(rig.read());
        assert_eq!(error.kind(), ErrorKind::Disconnected, "kind");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Read), "operation");
        assert_eq!(
            diagnostics.connection_state,
            Some(ConnectionState::Closed),
            "the state at the failure"
        );
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Transport),
            "category"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
        assert!(
            rig.factory
                .probes()
                .first()
                .expect("transport")
                .is_shut_down(),
            "close shut the transport down"
        );
    }

    // covers: SPEC mandatory-failure-cases / invalid configuration
    #[test]
    fn a_request_timeout_the_clock_cannot_represent_is_invalid_config_before_any_io() {
        let mut timeouts = Timeouts::default();
        timeouts.request = Duration::MAX;
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .timeouts(timeouts)
            .build()
            .expect("config");
        let rig = Rig::with(config, vec![]);
        let error = error_of(rig.read());
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "kind");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Read), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Validation),
            "category"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
    }

    // covers: SPEC mandatory-failure-cases / invalid configuration
    #[test]
    fn open_refuses_another_scheme_and_a_frame_limit_below_a_modbus_frame() {
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        factory.push_script(Script::default());
        let attempt = |config: ConnectionConfig| {
            block_on_with(
                &clock,
                ModbusConnection::open(
                    config,
                    Arc::new(factory.clone()),
                    Arc::new(clock.clone()),
                    ConnectionDefaults::default(),
                ),
            )
        };

        let other = ConnectionConfig::builder("sim", fake_endpoint())
            .build()
            .expect("config");
        let error = error_of(attempt(other));
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "scheme");
        assert_eq!(
            error.diagnostics().operation,
            Some(Operation::Connect),
            "operation"
        );

        let tiny = ResourceLimits::builder()
            .max_frame_bytes(259)
            .max_buffered_bytes(259)
            .build()
            .expect("limits");
        let small = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .limits(tiny)
            .build()
            .expect("config");
        assert_eq!(
            error_of(attempt(small)).kind(),
            ErrorKind::InvalidConfig,
            "frame limit"
        );
        assert!(factory.opens().is_empty(), "nothing was opened for either");

        let exact = ResourceLimits::builder()
            .max_frame_bytes(260)
            .max_buffered_bytes(260)
            .build()
            .expect("limits");
        let fits = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .limits(exact)
            .build()
            .expect("config");
        let connection = attempt(fits).expect("260 bytes is a whole frame");
        assert_eq!(
            connection.limits(),
            exact,
            "limits() is the configuration's"
        );
        assert_eq!(connection.state(), ConnectionState::Connected, "connected");
    }

    // ---- tracing ----

    /// Debug text without a `{:?}` in the test body.
    struct Shown<'a>(&'a dyn fmt::Debug);

    impl fmt::Display for Shown<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(self.0, f)
        }
    }

    /// One recorded event or span: where and when it happened, its name and level, and its
    /// fields rendered as text.
    #[derive(Debug, Clone)]
    struct Recorded {
        seq: u64,
        thread: ThreadId,
        name: String,
        level: Level,
        fields: BTreeMap<String, String>,
    }

    #[derive(Default)]
    struct Collector {
        spans: Mutex<BTreeMap<u64, Recorded>>,
        events: Mutex<Vec<Recorded>>,
        seq: AtomicU64,
    }

    impl Collector {
        fn record(&self, metadata: &Metadata<'_>) -> Recorded {
            Recorded {
                seq: self.seq.fetch_add(1, Ordering::Relaxed),
                thread: thread::current().id(),
                name: metadata.name().to_owned(),
                level: *metadata.level(),
                fields: BTreeMap::new(),
            }
        }
    }

    struct Fields<'a>(&'a mut BTreeMap<String, String>);

    impl Visit for Fields<'_> {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }

        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            self.0
                .insert(field.name().to_owned(), Shown(value).to_string());
        }
    }

    /// The process-wide subscriber of this test binary: a global default keeps the callsite
    /// interests stable while tests run in parallel threads, and `traced` keeps only the
    /// records of its own thread.
    struct Tap(Arc<Collector>);

    impl Subscriber for Tap {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, span: &Attributes<'_>) -> Id {
            let mut recorded = self.0.record(span.metadata());
            span.record(&mut Fields(&mut recorded.fields));
            let id = recorded.seq.saturating_add(1);
            self.0
                .spans
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, recorded);
            Id::from_u64(id)
        }

        fn record(&self, span: &Id, values: &Record<'_>) {
            if let Some(recorded) = self
                .0
                .spans
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(&span.into_u64())
            {
                values.record(&mut Fields(&mut recorded.fields));
            }
        }

        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

        fn event(&self, event: &Event<'_>) {
            let mut recorded = self.0.record(event.metadata());
            event.record(&mut Fields(&mut recorded.fields));
            self.0
                .events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(recorded);
        }

        fn enter(&self, _span: &Id) {}

        fn exit(&self, _span: &Id) {}
    }

    fn collector() -> &'static Collector {
        static COLLECTOR: OnceLock<Arc<Collector>> = OnceLock::new();
        COLLECTOR.get_or_init(|| {
            let collector = Arc::new(Collector::default());
            tracing::subscriber::set_global_default(Tap(Arc::clone(&collector)))
                .expect("the first install");
            collector
        })
    }

    /// Run `body` and return the spans and events it made on this thread.
    fn traced(body: impl FnOnce()) -> (Vec<Recorded>, Vec<Recorded>) {
        let collector = collector();
        // tracing-core files a callsite before it asks the default subscriber for its
        // interest, so a callsite another test first hits while `collector` installs the
        // tap can keep the `never` it got from no subscriber, and its spans are lost.
        // Recompute every interest now that the tap is the global default.
        tracing::callsite::rebuild_interest_cache();
        let start = collector.seq.load(Ordering::Relaxed);
        let me = thread::current().id();
        body();
        let mine = |recorded: &&Recorded| recorded.thread == me && recorded.seq >= start;
        let spans = collector
            .spans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(mine)
            .cloned()
            .collect();
        let events = collector
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(mine)
            .cloned()
            .collect();
        (spans, events)
    }

    // covers: SPEC mandatory-failure-cases / F4 transmitting and awaiting (logged)
    #[test]
    fn the_read_span_carries_scheme_redacted_endpoint_op_items_and_chunks() {
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        factory.push_script(Script::strict(vec![
            Step::Expect(adu(1, &[0x01, 0x00, 0x00, 0x00, 0x01])),
            Step::Reply(adu(1, &[0x01, 0x01, 0x01])),
            Step::Expect(request(2)),
            Step::Reply(reply(2, 5)),
        ]));
        let with_credentials = ConnectionConfig::builder(
            "modbus-tcp",
            Endpoint::Tcp {
                host: "plc.example".to_owned(),
                port: 502,
            },
        )
        .credentials(Credentials::new("operator", "example-only"))
        .build()
        .expect("config");
        let mut opened = None;
        let (open_spans, _) = traced(|| {
            opened = Some(
                block_on_with(
                    &clock,
                    ModbusConnection::open(
                        with_credentials,
                        Arc::new(factory.clone()),
                        Arc::new(clock.clone()),
                        ConnectionDefaults::default(),
                    ),
                )
                .expect("open"),
            );
        });
        let connection = opened.expect("a connection");
        let connect = open_spans
            .iter()
            .find(|span| span.name == "connect")
            .expect("a connect span");
        assert_eq!(connect.level, Level::INFO, "connect level");
        assert_eq!(
            connect.fields.get("op").map(String::as_str),
            Some("connect"),
            "connect op"
        );

        let request = ReadRequest::builder(connection.limits())
            .tag(tag("coil", "coil:1"))
            .tag(tag("register", "holding-register:1"))
            .build()
            .expect("request");
        let (spans, events) = traced(|| {
            drop(block_on_with(&clock, connection.read(request)).expect("the read"));
        });
        let read = spans
            .iter()
            .find(|span| span.name == "read")
            .expect("a read span");
        assert_eq!(read.level, Level::DEBUG, "debug level");
        let field = |name: &str| read.fields.get(name).map(String::as_str);
        assert_eq!(field("scheme"), Some("modbus-tcp"), "scheme");
        assert_eq!(field("endpoint"), Some("plc.example:502"), "endpoint");
        assert_eq!(field("op"), Some("read"), "op");
        assert_eq!(field("items"), Some("2"), "items");
        assert_eq!(field("chunks"), Some("2"), "chunks, recorded once planned");
        let txns: Vec<&str> = spans
            .iter()
            .filter(|span| span.name == "request")
            .filter_map(|span| span.fields.get("txn").map(String::as_str))
            .collect();
        assert_eq!(
            txns,
            ["1", "2"],
            "the session's request span nests per chunk"
        );

        let (close_spans, _) = traced(|| {
            block_on_with(&clock, connection.close()).expect("close");
        });
        let close = close_spans
            .iter()
            .find(|span| span.name == "close")
            .expect("a close span");
        assert_eq!(
            close.fields.get("op").map(String::as_str),
            Some("close"),
            "close op"
        );

        for record in open_spans
            .iter()
            .chain(&spans)
            .chain(&close_spans)
            .chain(&events)
        {
            for value in record.fields.values() {
                assert!(
                    !value.contains("example-only") && !value.contains("operator"),
                    "no credential in {}: {value}",
                    record.name
                );
            }
        }
    }

    // covers: SPEC connection-and-resource-behavior / read retry bounded (logged)
    #[test]
    fn a_retry_is_logged_at_debug_with_the_chunk_the_attempt_and_the_kind() {
        let mut timeouts = Timeouts::default();
        timeouts.request = secs(1);
        let mut retry = RetryPolicy::default();
        retry.max_attempts = NonZeroU32::new(2).expect("two");
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .timeouts(timeouts)
            .retry(retry)
            .build()
            .expect("config");
        let rig = Rig::with(
            config,
            vec![
                Step::Expect(request(1)),
                Step::Delay(Duration::from_millis(1500)),
                Step::Reply(reply(1, 1)),
                Step::Expect(request(2)),
                Step::Reply(reply(2, 2)),
            ],
        );
        let (_, events) = traced(|| {
            let response = rig.read().expect("the second attempt succeeds");
            assert_eq!(value_of(&response), PlcValue::I16(2), "its reply");
        });
        let retry = events
            .iter()
            .find(|event| {
                event.fields.get("message").map(String::as_str) == Some("retrying the chunk")
            })
            .expect("a retry event");
        assert_eq!(retry.level, Level::DEBUG, "debug level");
        let field = |name: &str| retry.fields.get(name).map(String::as_str);
        assert_eq!(field("chunk"), Some("0"), "chunk index");
        assert_eq!(field("attempts"), Some("1"), "attempts made");
        assert_eq!(field("kind"), Some("Timeout"), "kind");
    }

    #[test]
    fn write_has_a_span_and_a_read_only_connection_does_no_io() {
        let rig = Rig::open(vec![]);
        let request = stonecrab::WriteRequest::builder(rig.connection.limits())
            .item(tag("a", "holding-register:1"), PlcValue::I16(1))
            .build()
            .expect("write request");
        let (spans, _) = traced(|| {
            let error = error_of(block_on_with(&rig.clock, rig.connection.write(request)));
            assert_eq!(
                error.kind(),
                ErrorKind::Unsupported(Operation::Write),
                "kind"
            );
        });
        let write = spans
            .iter()
            .find(|span| span.name == "write")
            .expect("a write span");
        assert_eq!(
            write.fields.get("op").map(String::as_str),
            Some("write"),
            "op"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
    }

    // covers: MB-TCP-WRITE / a write has a span of its own and its request span says write
    #[test]
    fn a_write_that_goes_out_has_a_write_span_and_a_write_request_span() {
        let echo = adu(1, &[0x06, 0x00, 0x00, 0x00, 0x01]);
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .access(AccessPolicy::ReadWrite)
            .build()
            .expect("config");
        let rig = Rig::with(
            config,
            vec![Step::Expect(echo.clone()), Step::Reply(echo.clone())],
        );
        let request = stonecrab::WriteRequest::builder(rig.connection.limits())
            .item(tag("a", "holding-register:1"), PlcValue::I16(1))
            .build()
            .expect("write request");
        let (spans, events) = traced(|| {
            let response =
                block_on_with(&rig.clock, rig.connection.write(request)).expect("the write");
            assert_eq!(response.confirmed_count(), 1, "confirmed");
        });
        let field = |name: &str, key: &str| {
            spans
                .iter()
                .find(|span| span.name == name)
                .unwrap_or_else(|| panic!("a {name} span"))
                .fields
                .get(key)
                .cloned()
        };
        assert_eq!(field("write", "op").as_deref(), Some("write"), "op");
        assert_eq!(field("write", "items").as_deref(), Some("1"), "items");
        assert_eq!(
            field("request", "op").as_deref(),
            Some("write"),
            "the session's request span says what the frame does"
        );
        let done = events
            .iter()
            .find(|event| event.fields.get("message").map(String::as_str) == Some("write complete"))
            .expect("a completion event");
        assert_eq!(done.level, Level::DEBUG, "debug level");
        assert_eq!(done.fields.get("confirmed").map(String::as_str), Some("1"));
        assert_eq!(rig.sent(), vec![echo], "the write went out");
    }

    // covers: MB-TCP-WRITE / a write that went out and got no answer is logged at debug
    #[test]
    fn an_unconfirmed_write_is_logged_at_debug_with_its_kind() {
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .access(AccessPolicy::ReadWrite)
            .build()
            .expect("config");
        let rig = Rig::with(
            config,
            vec![Step::Expect(adu(1, &[0x06, 0x00, 0x00, 0x00, 0x01]))],
        );
        let request = stonecrab::WriteRequest::builder(rig.connection.limits())
            .item(tag("a", "holding-register:1"), PlcValue::I16(1))
            .build()
            .expect("write request");
        let (_, events) = traced(|| {
            let response =
                block_on_with(&rig.clock, rig.connection.write(request)).expect("an outcome");
            assert_eq!(response.unknown_count(), 1, "unknown");
        });
        let sent = events
            .iter()
            .find(|event| {
                event.fields.get("message").map(String::as_str)
                    == Some("a write was sent and not confirmed")
            })
            .expect("an event for the unconfirmed write");
        assert_eq!(sent.level, Level::DEBUG, "debug level");
        assert_eq!(sent.fields.get("kind").map(String::as_str), Some("Timeout"));
    }

    // covers: MB-TCP-PING / a request timeout the clock cannot represent fails the ping
    #[test]
    fn a_ping_with_a_request_timeout_the_clock_cannot_represent_is_invalid_config() {
        let mut timeouts = Timeouts::default();
        timeouts.request = Duration::MAX;
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .timeouts(timeouts)
            .build()
            .expect("config");
        let rig = Rig::with(config, vec![]);
        let error = error_of(rig.ping());
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "kind");
        assert!(rig.sent().is_empty(), "nothing was sent");
    }

    /// An ADU of `unit` as it goes on the wire.
    fn unit_adu(txn: u16, unit: u8, pdu: &[u8]) -> Vec<u8> {
        let mut bytes = adu(txn, pdu);
        *bytes.get_mut(6).expect("the unit byte") = unit;
        bytes
    }

    /// A configuration whose driver options name `address` as the ping address.
    fn pinging(address: &str) -> ConnectionConfig {
        let mut options = ModbusOptions::default();
        options.ping_address =
            ModbusAddress::parse(address, &AddressOptions::default()).expect("ping address");
        ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .driver_options(Arc::new(options))
            .build()
            .expect("config")
    }

    // covers: ADR-0011 addendum (S40) / the Modbus connection advertises ping
    #[test]
    fn the_connection_advertises_ping() {
        let rig = Rig::open(vec![]);
        assert!(rig.connection.capabilities().ping, "ping");
    }

    // covers: MB-TCP-PING / one read of the configured address in each area
    #[test]
    fn a_ping_sends_exactly_one_read_of_the_configured_address() {
        // (ping address, the unit and request PDU on the wire, the reply PDU)
        let cases: [(&str, u8, &[u8], &[u8]); 6] = [
            // The default, 4x00001:BOOL, is holding register 1.
            ("default", 1, &[3, 0, 0, 0, 1], &[3, 2, 0, 1]),
            ("coil:5", 1, &[1, 0, 4, 0, 1], &[1, 1, 1]),
            ("discrete-input:3", 1, &[2, 0, 2, 0, 1], &[2, 1, 0]),
            ("input-register:2:UINT", 1, &[4, 0, 1, 0, 1], &[4, 2, 0, 9]),
            // A DINT spans two registers, as in a read.
            (
                "holding-register:10:DINT",
                1,
                &[3, 0, 9, 0, 2],
                &[3, 4, 0, 1, 0, 2],
            ),
            // The unit of the address wins over the default unit.
            (
                "holding-register:1:UINT{unit-id: 10}",
                10,
                &[3, 0, 0, 0, 1],
                &[3, 2, 0, 1],
            ),
        ];
        for (address, unit, request_pdu, reply_pdu) in cases {
            let rig = Rig::with(
                if address == "default" {
                    config(fake_endpoint())
                } else {
                    pinging(address)
                },
                vec![
                    Step::Expect(unit_adu(1, unit, request_pdu)),
                    Step::Reply(unit_adu(1, unit, reply_pdu)),
                ],
            );
            rig.ping()
                .unwrap_or_else(|error| panic!("{address}: {error}"));
            assert_eq!(
                rig.sent(),
                vec![unit_adu(1, unit, request_pdu)],
                "{address}: one request"
            );
            assert_eq!(
                rig.connection.state(),
                ConnectionState::Connected,
                "{address}"
            );
        }
    }

    // covers: MB-QUIRK-D / any correlated reply, an exception included, answers the ping
    #[test]
    fn a_data_reply_and_an_exception_reply_both_answer_the_ping() {
        // Exception 02, ILLEGAL DATA ADDRESS, for function 03.
        let refusal = adu(1, &[0x83, 0x02]);
        for (name, answer) in [("data", reply(1, 7)), ("exception", refusal)] {
            let rig = Rig::open(vec![
                Step::Expect(request(1)),
                Step::Reply(answer),
                Step::Expect(request(2)),
                Step::Reply(reply(2, 8)),
            ]);
            rig.ping().unwrap_or_else(|error| panic!("{name}: {error}"));
            let response = rig.read().expect("the next read");
            assert_eq!(value_of(&response), PlcValue::I16(8), "{name}: the session");
            assert_eq!(rig.sent(), vec![request(1), request(2)], "{name}: the wire");
        }
    }

    // covers: SPEC mandatory-failure-cases / F2 timeout, ping is never retried
    #[test]
    fn a_silent_peer_makes_the_ping_a_timeout_at_the_request_timeout_without_a_retry() {
        let mut retry = RetryPolicy::default();
        retry.max_attempts = NonZeroU32::new(3).expect("positive");
        retry.retry_on = std::iter::once(ErrorKind::Timeout).collect();
        let mut timeouts = Timeouts::default();
        timeouts.request = secs(2);
        let config = ConnectionConfig::builder("modbus-tcp", fake_endpoint())
            .timeouts(timeouts)
            .retry(retry)
            .build()
            .expect("config");
        let rig = Rig::with(config, vec![Step::Expect(request(1))]);
        let error = error_of(rig.ping());
        assert_eq!(error.kind(), ErrorKind::Timeout, "kind");
        assert_eq!(
            rig.clock.now().saturating_duration_since(rig.t0),
            secs(2),
            "the fake clock moved to timeouts.request"
        );
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Ping), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Transport),
            "category"
        );
        assert_eq!(diagnostics.retries, 0, "retries");
        assert_eq!(rig.sent(), vec![request(1)], "one request, no retry");
    }

    // covers: SPEC mandatory-failure-cases / F5 network outage, through ping
    #[test]
    fn a_peer_that_closes_before_answering_is_disconnected_for_the_ping() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::CloseAt(0)]);
        let error = error_of(rig.ping());
        assert_eq!(error.kind(), ErrorKind::Disconnected, "kind");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Ping), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Transport),
            "category"
        );
        assert!(
            matches!(
                diagnostics.connection_state,
                Some(ConnectionState::Reconnecting { .. })
            ),
            "the state at the failure"
        );
    }

    // covers: SPEC mandatory-failure-cases / F5 explicit shutdown, through ping
    #[test]
    fn a_ping_after_close_is_disconnected_without_io() {
        let rig = Rig::open(vec![]);
        block_on_with(&rig.clock, rig.connection.close()).expect("close");
        let error = error_of(rig.ping());
        assert_eq!(error.kind(), ErrorKind::Disconnected, "kind");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Ping), "operation");
        assert_eq!(
            diagnostics.connection_state,
            Some(ConnectionState::Closed),
            "the state at the failure"
        );
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Transport),
            "category"
        );
        assert!(rig.sent().is_empty(), "nothing was sent");
    }

    // covers: SPEC mandatory-failure-cases / F4 transmitting and awaiting, ping and read share the slot
    #[test]
    fn a_ping_and_a_read_exclude_each_other_before_any_io() {
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            Step::Delay(secs(1)),
            Step::Reply(reply(1, 1)),
            Step::Expect(request(2)),
            Step::Delay(secs(1)),
            Step::Reply(reply(2, 2)),
        ]);

        let mut read = rig.connection.read(rig.request(None, None));
        assert!(poll_once(&mut read).is_pending(), "the read waits");
        let refused = error_of(rig.ping());
        assert_eq!(
            refused.kind(),
            ErrorKind::Backpressure,
            "a ping during a read"
        );
        let diagnostics = refused.diagnostics();
        assert_eq!(diagnostics.operation, Some(Operation::Ping), "operation");
        assert_eq!(
            diagnostics.category,
            Some(FailureCategory::Validation),
            "category"
        );
        assert_eq!(
            rig.sent(),
            vec![request(1)],
            "the refused ping sent nothing"
        );
        let outcome = block_on_with(&rig.clock, read);
        assert_eq!(
            value_of(&outcome.expect("the read")),
            PlcValue::I16(1),
            "read"
        );

        let mut ping = rig.connection.ping();
        assert!(poll_once(&mut ping).is_pending(), "the ping waits");
        let refused = error_of(rig.read());
        assert_eq!(
            refused.kind(),
            ErrorKind::Backpressure,
            "a read during a ping"
        );
        let again = error_of(block_on_with(&rig.clock, rig.connection.ping()));
        assert_eq!(
            again.kind(),
            ErrorKind::Backpressure,
            "a ping during a ping"
        );
        block_on_with(&rig.clock, ping).expect("the ping");
        assert_eq!(rig.sent(), vec![request(1), request(2)], "the wire");
    }

    // covers: SPEC mandatory-failure-cases / F4 cancellation (awaiting), ping
    #[test]
    fn a_dropped_ping_frees_the_slot_and_its_late_reply_is_discarded() {
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            Step::Expect(request(2)),
            // The reply to the dropped ping arrives only now, then the one to the read.
            Step::Reply(reply(1, 111)),
            Step::Reply(reply(2, 222)),
        ]);
        let mut ping = rig.connection.ping();
        assert!(poll_once(&mut ping).is_pending(), "the ping waits");
        drop(ping);
        let response = rig.read().expect("a read after the ping was dropped");
        assert_eq!(value_of(&response), PlcValue::I16(222), "its own reply");
        assert_eq!(rig.sent(), vec![request(1), request(2)], "the wire");
        assert_eq!(rig.connection.state(), ConnectionState::Connected, "state");
    }

    // covers: MB-CFG-PING-ADDRESS / the driver passes the connection string's ping-address on
    #[test]
    fn the_driver_pings_the_address_of_its_connection_string() {
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        factory.push_script(Script::strict(vec![
            Step::Expect(adu(1, &[0x01, 0x00, 0x04, 0x00, 0x01])),
            Step::Reply(adu(1, &[0x01, 0x01, 0x01])),
        ]));
        let driver = ModbusTcpDriver::new()
            .with_clock(Arc::new(clock.clone()))
            .with_transport_factory(Arc::new(factory.clone()));
        let config = driver
            .parse_config("modbus-tcp://127.0.0.1:5020?ping-address=coil:5")
            .expect("config");
        let connection = block_on_with(&clock, driver.connect(config)).expect("connect");
        assert!(connection.capabilities().ping, "the connection");
        assert!(driver.capabilities().ping, "the driver");
        block_on_with(&clock, connection.ping()).expect("ping");
        let probes = factory.probes();
        let sent = probes.first().expect("transport").sent();
        assert_eq!(
            sent.iter().map(|frame| frame.to_vec()).collect::<Vec<_>>(),
            vec![adu(1, &[0x01, 0x00, 0x04, 0x00, 0x01])],
            "one read of coil 5"
        );
    }

    // covers: MB-TCP-PING / ping has a span of its own
    #[test]
    fn ping_has_a_span_with_scheme_and_op() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::Reply(reply(1, 1))]);
        let (spans, _) = traced(|| rig.ping().expect("ping"));
        let ping = spans
            .iter()
            .find(|span| span.name == "ping")
            .expect("a ping span");
        assert_eq!(
            ping.fields.get("op").map(String::as_str),
            Some("ping"),
            "op"
        );
        assert_eq!(
            ping.fields.get("scheme").map(String::as_str),
            Some("modbus-tcp"),
            "scheme"
        );
    }

    // covers: MB-TCP-SUBSCRIBE / subscribe has a span of its own, each tick a read span
    #[test]
    fn subscribe_has_a_span_and_each_polling_read_has_a_read_span() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::Reply(reply(1, 1))]);
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::Cyclic(secs(1)),
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let (spans, _) = traced(|| {
            let mut subscription =
                block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
            drop(next_event(&rig, &mut subscription));
        });
        let subscribe = spans
            .iter()
            .find(|span| span.name == "subscribe")
            .expect("a subscribe span");
        for (field, value) in [
            ("op", "subscribe"),
            ("scheme", "modbus-tcp"),
            ("items", "1"),
        ] {
            assert_eq!(
                subscribe.fields.get(field).map(String::as_str),
                Some(value),
                "{field}"
            );
        }
        assert!(
            spans
                .iter()
                .any(|span| span.name == "read" && span.seq > subscribe.seq),
            "the tick read has its own read span"
        );
    }

    /// A subscription request for `tags` under `kind`.
    fn subscribing(
        rig: &Rig,
        kind: stonecrab::SubscriptionKind,
        tags: Vec<Tag>,
    ) -> stonecrab::SubscribeRequestBuilder {
        tags.into_iter().fold(
            stonecrab::SubscribeRequest::builder(
                rig.connection.limits(),
                kind,
                stonecrab::QueuePolicy::DropOldest,
            ),
            stonecrab::SubscribeRequestBuilder::tag,
        )
    }

    /// A responder that answers every read of holding register 1 with the next of
    /// `values`, `None` being exception 02, echoing the transaction id.
    fn answering(values: Vec<Option<u16>>) -> Step {
        let mut values = values.into_iter();
        Step::respond(move |request| {
            let txn = u16::from_be_bytes(*request.first_chunk::<2>()?);
            Some(match values.next()? {
                Some(value) => reply(txn, value),
                None => adu(txn, &[0x83, 0x02]),
            })
        })
    }

    fn next_event(rig: &Rig, subscription: &mut stonecrab::Subscription) -> stonecrab::ReadItem {
        block_on_with(&rig.clock, subscription.recv())
            .expect("recv never fails")
            .expect("an event")
    }

    // covers: MB-TCP-SUBSCRIBE / a subscribe is checked like a read, before any I/O
    #[test]
    fn a_subscribe_is_refused_before_any_io_for_an_event_a_bad_tag_a_token_or_a_deadline() {
        let rig = Rig::open(Vec::new());
        let cyclic = stonecrab::SubscriptionKind::Cyclic(secs(1));
        let token = CancellationToken::new();
        token.cancel();
        let foreign = Tag::new(
            TagId::new("f").expect("id"),
            Arc::new(stonecrab::testkit::FixtureAddress::new("f", None)),
        );
        let two = tag("two", "holding-register:1").with_count(NonZeroU32::MIN.saturating_add(1));
        for (request, kind, category) in [
            (
                subscribing(&rig, cyclic, Vec::new()).tag_with_options(
                    tag("a", "holding-register:1"),
                    stonecrab::SubscribeOptions::default().with_server_queue_size(4),
                ),
                ErrorKind::Unsupported(Operation::Subscribe),
                FailureCategory::Validation,
            ),
            (
                subscribing(
                    &rig,
                    stonecrab::SubscriptionKind::Event,
                    vec![tag("a", "holding-register:1")],
                ),
                ErrorKind::Unsupported(Operation::Subscribe),
                FailureCategory::Validation,
            ),
            (
                subscribing(&rig, cyclic, vec![foreign]),
                ErrorKind::InvalidAddress,
                FailureCategory::Validation,
            ),
            (
                subscribing(&rig, cyclic, vec![two]),
                ErrorKind::InvalidConfig,
                FailureCategory::Validation,
            ),
            (
                subscribing(&rig, cyclic, vec![tag("a", "holding-register:1")])
                    .cancel(token.clone()),
                ErrorKind::Cancelled,
                FailureCategory::Validation,
            ),
            (
                subscribing(&rig, cyclic, vec![tag("a", "holding-register:1")])
                    .deadline(Deadline::at(rig.clock.now())),
                ErrorKind::Timeout,
                FailureCategory::Transport,
            ),
        ] {
            let wanted = request.build().expect("request");
            let error = error_of(block_on_with(&rig.clock, rig.connection.subscribe(wanted)));
            assert_eq!(error.kind(), kind, "{error}");
            let diagnostics = error.diagnostics();
            assert_eq!(
                diagnostics.operation,
                Some(Operation::Subscribe),
                "{kind:?}"
            );
            assert_eq!(diagnostics.category, Some(category), "{kind:?}");
        }
        assert!(rig.sent().is_empty(), "nothing reached the wire");
        block_on_with(&rig.clock, rig.connection.close()).expect("close");
        let wanted = subscribing(&rig, cyclic, vec![tag("a", "holding-register:1")])
            .build()
            .expect("request");
        let error = error_of(block_on_with(&rig.clock, rig.connection.subscribe(wanted)));
        assert_eq!(error.kind(), ErrorKind::Disconnected, "a closed connection");
    }

    // covers: MB-TCP-SUBSCRIBE / change-of-state at 1000 ms delivers the first value, each
    // change and an exception once
    #[test]
    fn change_of_state_polls_every_second_and_delivers_only_changes() {
        let rig = Rig::open(vec![answering(vec![
            Some(5),
            Some(5),
            Some(7),
            None,
            None,
            Some(7),
        ])]);
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::ChangeOfState,
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let mut subscription =
            block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
        assert_eq!(subscription.interval(), Some(secs(1)), "upstream's default");
        for (value, at) in [
            (Some(PlcValue::I16(5)), 0),
            (Some(PlcValue::I16(7)), 2),
            (None, 3),
            (Some(PlcValue::I16(7)), 5),
        ] {
            let event = next_event(&rig, &mut subscription);
            assert_eq!(event.outcome().as_ref().ok(), value.as_ref(), "at {at} s");
            if value.is_none() {
                assert_eq!(
                    event
                        .outcome()
                        .as_ref()
                        .err()
                        .map(stonecrab::ItemError::kind),
                    Some(ErrorKind::InvalidAddress),
                    "exception 02"
                );
            }
            assert_eq!(
                event.sampled_at().saturating_duration_since(rig.t0),
                secs(at)
            );
        }
        assert_eq!(rig.sent().len(), 6, "a read every second");
        assert_eq!(subscription.loss().skipped, 0, "no tick skipped");
    }

    // covers: MB-TCP-SUBSCRIBE / a polling read and a user read share the one in-flight slot
    #[test]
    fn a_polling_read_and_a_user_read_never_run_together() {
        // A user read while a polling read waits for its reply is refused before any I/O.
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            Step::Delay(Duration::from_millis(500)),
            Step::Reply(reply(1, 5)),
        ]);
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::Cyclic(secs(1)),
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let mut subscription =
            block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
        let mut polling = subscription.recv();
        assert!(
            poll_once(&mut polling).is_pending(),
            "the polling read waits"
        );
        let refused = error_of(rig.read());
        assert_eq!(refused.kind(), ErrorKind::Backpressure, "the slot is taken");
        assert_eq!(rig.sent(), vec![request(1)], "the user read sent nothing");
        let event = block_on_with(&rig.clock, polling)
            .expect("recv never fails")
            .expect("an event");
        assert_eq!(
            event.outcome().as_ref().ok(),
            Some(&PlcValue::I16(5)),
            "value"
        );
        drop(subscription);

        // A tick that comes due while a user read holds the slot is skipped.
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            Step::Delay(Duration::from_millis(2500)),
            Step::Reply(reply(1, 1)),
            Step::Expect(request(2)),
            Step::Reply(reply(2, 2)),
        ]);
        let mut user = rig.connection.read(rig.request(None, None));
        assert!(poll_once(&mut user).is_pending(), "the user read waits");
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::Cyclic(secs(1)),
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let mut subscription =
            block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
        let mut polling = subscription.recv();
        assert!(
            poll_once(&mut polling).is_pending(),
            "tick 0 found the slot taken"
        );
        // No read is in flight, so dropping the recv cancels nothing.
        drop(polling);
        assert_eq!(subscription.loss().skipped, 1, "and was skipped");
        let response = block_on_with(&rig.clock, user).expect("the user read");
        assert_eq!(value_of(&response), PlcValue::I16(1), "the user's value");
        let event = block_on_with(&rig.clock, subscription.recv())
            .expect("recv never fails")
            .expect("an event");
        assert_eq!(
            event.outcome().as_ref().ok(),
            Some(&PlcValue::I16(2)),
            "value"
        );
        assert_eq!(
            event.sampled_at().saturating_duration_since(rig.t0),
            Duration::from_millis(2500),
            "sampled once the slot was free, late"
        );
        assert_eq!(
            subscription.loss().skipped,
            2,
            "tick 1 came due while the user read ran and tick 2 was taken late"
        );
    }

    // covers: ADR-0020 addendum S55 / a dropped connection ends the wait for a tick at once
    #[test]
    fn dropping_the_connection_ends_a_wait_for_the_next_tick_at_once() {
        let rig = Rig::open(vec![answering(vec![Some(3)])]);
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::Cyclic(secs(3600)),
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let mut subscription =
            block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
        drop(next_event(&rig, &mut subscription));
        let mut waiting = subscription.recv();
        assert!(
            poll_once(&mut waiting).is_pending(),
            "waiting for the next tick"
        );
        let Rig {
            clock, connection, ..
        } = rig;
        let before = clock.now();
        drop(connection);
        assert!(
            matches!(poll_once(&mut waiting), Poll::Ready(Ok(None))),
            "the drop ends the subscription"
        );
        assert_eq!(clock.now(), before, "without waiting for the tick");
    }

    // covers: SPEC mandatory-failure-cases / F5 network outage; a subscription survives a reconnect
    #[test]
    fn a_tick_that_finds_the_link_down_is_skipped_and_the_subscription_survives_the_reconnect() {
        let rig = Rig::open(vec![Step::Expect(request(1)), Step::CloseAt(0)]);
        rig.factory
            .push_script(Script::new(vec![answering(vec![Some(9)])]));
        let wanted = subscribing(
            &rig,
            stonecrab::SubscriptionKind::Cyclic(secs(1)),
            vec![tag("a", "holding-register:1")],
        )
        .build()
        .expect("request");
        let mut subscription =
            block_on_with(&rig.clock, rig.connection.subscribe(wanted)).expect("subscribe");
        let event = next_event(&rig, &mut subscription);
        assert_eq!(
            event.outcome().as_ref().ok(),
            Some(&PlcValue::I16(9)),
            "value"
        );
        assert_eq!(
            event.sampled_at().saturating_duration_since(rig.t0),
            secs(1),
            "tick 1, after the reconnect"
        );
        assert_eq!(subscription.loss().skipped, 1, "tick 0 met the lost link");
        assert_eq!(rig.factory.opens().len(), 2, "one reconnect");
        assert_eq!(rig.connection.state(), ConnectionState::Connected, "state");
    }

    /// A read of the tags `(id, address)`, answered or failed as a whole.
    fn read_of(rig: &Rig, tags: &[(&str, &str)]) -> Result<ReadResponse> {
        let mut builder = ReadRequest::builder(rig.connection.limits());
        for (id, address) in tags {
            builder = builder.tag(tag(id, address));
        }
        let request = builder.build()?;
        block_on_with(&rig.clock, rig.connection.read(request))
    }

    /// The error of the item `id`, which is expected to have failed.
    fn item_error<'a>(response: &'a ReadResponse, id: &str) -> &'a stonecrab::ItemError {
        response
            .get(&TagId::new(id).expect("tag id"))
            .expect("the item")
            .outcome()
            .as_ref()
            .expect_err("the item fails")
    }

    // covers: SPEC mandatory-failure-cases / F5 Modbus level; MB-READ-MATCH
    // A reply that decodes but holds fewer registers than the chunk asked for answers no
    // member: each one fails with MalformedData and the reply as received, the chunk of
    // another area is read as usual, and the stream is aligned for the next read.
    #[test]
    fn a_short_reply_fails_every_member_of_its_chunk_and_keeps_the_reply_bytes() {
        let rig = Rig::open(vec![
            // A DINT and an INT after it are one chunk of three registers; the device sends
            // one (what libmodbus does for a read of two, S52a).
            Step::Expect(adu(1, &[0x03, 0x00, 0x00, 0x00, 0x03])),
            Step::Reply(adu(1, &[0x03, 0x02, 0x02, 0x2B])),
            Step::Expect(adu(2, &[0x04, 0x00, 0x00, 0x00, 0x01])),
            Step::Reply(adu(2, &[0x04, 0x02, 0x00, 0x07])),
            Step::Expect(request(3)),
            Step::Reply(reply(3, 99)),
        ]);
        let response = read_of(
            &rig,
            &[
                ("dint", "holding-register:1:DINT"),
                ("int", "holding-register:3"),
                ("input", "input-register:1"),
            ],
        )
        .expect("the read completes: a short reply is the members' failure");
        assert_eq!(response.split_into().get(), 2, "two chunks");
        for id in ["dint", "int"] {
            let error = item_error(&response, id);
            assert_eq!(error.kind(), ErrorKind::MalformedData, "{id}: kind");
            assert_eq!(
                error.error().diagnostics().category,
                Some(FailureCategory::Protocol),
                "{id}: a protocol failure"
            );
            let status = error.status().expect("a status");
            assert_eq!(status.protocol(), "modbus", "{id}: protocol");
            assert_eq!(
                status.raw(),
                Some(&[0x03, 0x02, 0x02, 0x2B][..]),
                "{id}: the reply PDU as received"
            );
        }
        assert_eq!(
            response
                .get(&TagId::new("input").expect("tag id"))
                .expect("the item")
                .outcome()
                .as_ref()
                .ok(),
            Some(&PlcValue::I16(7)),
            "the other chunk is read as usual"
        );

        let after = read_of(&rig, &[("a", "holding-register:1")]).expect("the next read");
        assert_eq!(after.iter_failed().count(), 0, "the stream is aligned");
        assert_eq!(rig.connection.state(), ConnectionState::Connected, "state");
    }

    // covers: SPEC mandatory-failure-cases / F5 Modbus level; MB-READ-MATCH
    // The same for a bit read whose byte count is not the one the quantity needs.
    #[test]
    fn a_coil_reply_with_the_wrong_byte_count_keeps_the_reply_bytes() {
        let rig = Rig::open(vec![
            Step::Expect(adu(1, &[0x01, 0x00, 0x00, 0x00, 0x01])),
            Step::Reply(adu(1, &[0x01, 0x02, 0xAA, 0xBB])),
        ]);
        let response = read_of(&rig, &[("c", "coil:1")]).expect("the read completes");
        let error = item_error(&response, "c");
        assert_eq!(error.kind(), ErrorKind::MalformedData, "kind");
        assert_eq!(
            error.status().and_then(stonecrab::ProtocolStatus::raw),
            Some(&[0x01, 0x02, 0xAA, 0xBB][..]),
            "the reply PDU as received"
        );
    }

    // covers: SPEC mandatory-failure-cases / F2 incorrect transaction and unit ids, delayed replies after timeout
    // `stats` shows what the session discarded: the stale reply of a request that timed out
    // is late, a reply of another transaction is mismatched, and the guard's counters ride
    // along.
    #[test]
    fn stats_count_a_late_reply_and_a_mismatched_reply() {
        let rig = Rig::open(vec![
            Step::Expect(request(1)),
            // The reply to request 1 arrives three seconds in, after its 1 s deadline.
            Step::LateReply(secs(3)),
            Step::Reply(reply(1, 111)),
            Step::Expect(request(2)),
            // A reply of transaction 900 comes first, then the right one.
            Step::Reply(reply(900, 5)),
            Step::Reply(reply(2, 222)),
        ]);
        assert_eq!(
            rig.connection.stats(),
            stonecrab::modbus::SessionStats::default(),
            "nothing yet"
        );
        let deadline = Deadline::after(rig.t0, secs(1)).expect("deadline");
        let timed_out = error_of(block_on_with(
            &rig.clock,
            rig.connection.read(rig.request(Some(deadline), None)),
        ));
        assert_eq!(timed_out.kind(), ErrorKind::Timeout, "no reply in time");
        let stats = rig.connection.stats();
        assert_eq!(
            (stats.late_replies, stats.mismatched_replies),
            (0, 0),
            "the stale reply has not been met yet"
        );
        assert_eq!(stats.guard.timeouts, 1, "the timeout");

        let response = rig.read().expect("the second read");
        assert_eq!(value_of(&response), PlcValue::I16(222), "its own reply");
        let stats = rig.connection.stats();
        assert_eq!(stats.late_replies, 1, "the stale reply of request 1");
        assert_eq!(stats.mismatched_replies, 1, "the reply of transaction 900");
        assert_eq!(stats.guard.requests, 2, "two requests went out");
        assert_eq!(stats.guard.timeouts, 1, "one timeout");
        assert_eq!(
            stats.guard.discarded_frames, 0,
            "no reader ran, so the session saw both frames"
        );
    }
}
