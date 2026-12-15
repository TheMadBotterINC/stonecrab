//! Real-clock fault tests against the disposable open62541 peer behind Toxiproxy.
//! Run serially with the harness in `interop/opcua-toxi`. The tests share a proxy
//! and a container. The observer has its own proxy and no write permission.
#![cfg(feature = "opcua")]
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use stonecrab::opcua::{OpcuaAddress, OpcuaDriver};
    use stonecrab::{
        Connection, ConnectionState, Deadline, Driver, ErrorKind, PlcValue, QueuePolicy,
        ReadRequest, SubscribeOptions, SubscribeRequest, Subscription, SubscriptionKind,
        SubscriptionMode, Tag, TagId, UnknownReason, WriteOutcome, WriteRequest, WriteResponse,
    };

    const API: &str = "STONECRAB_INTEROP_TOXIPROXY";
    const MAIN: &str = "STONECRAB_INTEROP_TOXIPROXY_OPEN62541";
    const OBSERVER: &str = "STONECRAB_INTEROP_TOXIPROXY_OBSERVER";
    const CONTAINER: &str = "stonecrab-toxi-open62541";
    const TOXICS: &str = "/proxies/opcua/toxics";
    const SHORT: Duration = Duration::from_millis(500);
    const LONG: Duration = Duration::from_secs(4);
    const SLACK: Duration = Duration::from_secs(1);
    const INTEGER: &str = "ns=1;s=scalar/Int32";
    const TEXT: &str = "ns=1;s=scalar/String";
    const LARGE: &str = "ns=1;s=large/Int32_4000";
    const WRITABLE: &str = "ns=1;s=writable/Int32";
    const INITIAL: i32 = -123_456_789;

    fn environment(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("set {name} via interop/opcua-toxi"))
    }

    // This tiny HTTP client talks only to the loopback API of the test harness.
    fn request(api: SocketAddr, method: &str, path: &str, body: &str) -> std::io::Result<()> {
        let mut socket = TcpStream::connect_timeout(&api, LONG)?;
        socket.set_read_timeout(Some(LONG))?;
        socket.set_write_timeout(Some(LONG))?;
        write!(
            socket,
            "{method} {path} HTTP/1.1\r\nHost: {api}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )?;
        let mut reply = String::new();
        socket.read_to_string(&mut reply)?;
        if !reply.starts_with("HTTP/1.1 2") {
            return Err(std::io::Error::other(format!(
                "{method} {path} failed: {reply}"
            )));
        }
        Ok(())
    }

    fn docker(action: &str) -> std::io::Result<()> {
        let output = Command::new("docker").args([action, CONTAINER]).output()?;
        if !output.status.success() {
            return Err(std::io::Error::other(format!(
                "docker {action} {CONTAINER} failed: {}",
                std::str::from_utf8(&output.stderr).unwrap_or("(non-UTF-8 stderr)")
            )));
        }
        Ok(())
    }

    struct Faults {
        api: SocketAddr,
        restore: Option<&'static str>,
    }

    impl Faults {
        fn new() -> Self {
            let api = environment(API)
                .parse::<SocketAddr>()
                .expect("numeric API host:port");
            assert!(api.ip().is_loopback(), "the API must be local");
            request(api, "POST", "/reset", "").unwrap();
            Self { api, restore: None }
        }

        fn add(&self, kind: &str, direction: &str, attributes: &str) {
            let body = format!(
                r#"{{"name":"{direction}","type":"{kind}","stream":"{direction}","toxicity":1.0,"attributes":{attributes}}}"#
            );
            request(self.api, "POST", TOXICS, &body).unwrap();
        }

        fn remove(&self, direction: &str) {
            request(self.api, "DELETE", &format!("{TOXICS}/{direction}"), "").unwrap();
        }

        fn pause(&mut self) {
            docker("pause").unwrap();
            self.restore = Some("unpause");
        }

        fn kill(&mut self) {
            docker("kill").unwrap();
            self.restore = Some("start");
        }

        fn resume(&mut self) {
            let action = self.restore.expect("the peer is paused or stopped");
            docker(action).unwrap();
            self.restore = None;
            if action == "start" {
                // The disposable server regenerates its PKI. Wait for HEL/ACK
                // through both clean proxies before testing the first reconnect.
                let status = Command::new("./interop/opcua-toxi/interop.sh")
                    .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
                    .arg("wait")
                    .status()
                    .expect("run the readiness probe");
                assert!(status.success(), "the restarted server must become ready");
            }
        }
    }

    impl Drop for Faults {
        fn drop(&mut self) {
            // Best effort on panic, without masking the original failure.
            let _reset = request(self.api, "POST", "/reset", "");
            if let Some(action) = self.restore {
                let _restored = docker(action);
            }
        }
    }

    fn tag(address: &str) -> Tag {
        Tag::new(
            TagId::new("probe").unwrap(),
            Arc::new(OpcuaAddress::parse(address).unwrap()),
        )
    }

    struct Client(Box<dyn Connection>);

    impl Client {
        async fn connect(variable: &str, access: &str) -> Self {
            let base = environment(variable);
            let host = base
                .strip_prefix("opcua://")
                .and_then(|url| url.split(['/', '?']).next())
                .expect("proxied OPC UA address")
                .parse::<SocketAddr>()
                .expect("numeric host:port");
            assert!(
                host.ip().is_loopback(),
                "only use the disposable local peer"
            );
            let uri = format!(
                "{base}&access={access}&encoding.receive-buffer-size=8192&handshake-timeout-ms=8000&request-timeout-ms=5000"
            );
            let driver = OpcuaDriver::new();
            let config = driver.parse_config(&uri).expect("valid proxied endpoint");
            let client = Self(
                driver
                    .connect(config)
                    .await
                    .expect("open an OPC UA session"),
            );
            client.expect(INTEGER, &PlcValue::I32(INITIAL)).await;
            client
        }

        async fn read(&self, address: &str, within: Duration) -> stonecrab::Result<PlcValue> {
            let request = ReadRequest::builder(self.0.limits())
                .tag(tag(address))
                .deadline(Deadline::after(Instant::now(), within).unwrap())
                .build()
                .unwrap();
            let reply = tokio::time::timeout(within.saturating_add(SLACK), self.0.read(request))
                .await
                .expect("read must finish within its deadline and scheduler allowance")?;
            let [item] = reply.items() else {
                panic!("expected one read result")
            };
            assert_eq!(item.tag().as_str(), "probe");
            assert_eq!(item.status().unwrap().code(), 0);
            Ok(item.outcome().as_ref().expect("a good value").clone())
        }

        async fn expect(&self, address: &str, expected: &PlcValue) {
            assert_eq!(&self.read(address, LONG).await.unwrap(), expected);
            assert_eq!(self.0.state(), ConnectionState::Connected);
        }

        async fn other(&self) {
            self.expect(TEXT, &PlcValue::String("stonecrab".to_owned()))
                .await;
        }

        async fn timeout(&self) {
            let started = Instant::now();
            let error = self.read(INTEGER, SHORT).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Timeout);
            at_deadline(started.elapsed());
            assert_eq!(self.0.state(), ConnectionState::Connected);
        }

        async fn disconnected(&self, address: &str) {
            let started = Instant::now();
            let error = self.read(address, LONG).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Disconnected);
            assert!(
                started.elapsed() < LONG,
                "disconnect must precede the deadline"
            );
            assert!(matches!(
                self.0.state(),
                ConnectionState::Reconnecting { .. }
            ));
        }

        async fn large(&self) {
            let PlcValue::List(values) = self.read(LARGE, LONG).await.unwrap() else {
                panic!("expected a multi-chunk Int32 array");
            };
            assert_eq!(values.len(), 4000);
            for (expected, actual) in (0_i32..).zip(values) {
                assert_eq!(actual, PlcValue::I32(expected));
            }
        }

        async fn subscribe(&self) -> Subscription {
            let request = SubscribeRequest::builder(
                self.0.limits(),
                SubscriptionKind::ChangeOfState,
                QueuePolicy::Backpressure,
            )
            .tag_with_options(
                tag("ns=1;s=counter;UDINT"),
                SubscribeOptions::default().with_sampling_interval(Duration::from_millis(250)),
            )
            .build()
            .unwrap();
            let mut stream = self.0.subscribe(request).await.unwrap();
            assert_eq!(stream.mode(), SubscriptionMode::Native);
            assert_eq!(stream.refused().len(), 0);
            let first = tokio::time::timeout(LONG, stream.recv())
                .await
                .expect("first native notification")
                .unwrap()
                .expect("live stream");
            assert_eq!(first.tag().as_str(), "probe");
            assert!(matches!(first.outcome(), Ok(PlcValue::U32(_))));
            assert_eq!(stream.end_reason(), None);
            stream
        }

        async fn write(&self, value: i32, within: Duration) -> WriteResponse {
            let request = WriteRequest::builder(self.0.limits())
                .item(tag(WRITABLE), PlcValue::I32(value))
                .deadline(Deadline::after(Instant::now(), within).unwrap())
                .build()
                .unwrap();
            tokio::time::timeout(within.saturating_add(SLACK), self.0.write(request))
                .await
                .expect("bounded write")
                .expect("the sent write has an outcome")
        }

        async fn close(self) {
            self.0.close().await.expect("close the recovered session");
            assert_eq!(self.0.state(), ConnectionState::Closed);
        }
    }

    fn at_deadline(elapsed: Duration) {
        assert!(
            elapsed >= SHORT.saturating_sub(Duration::from_millis(20))
                && elapsed <= SHORT.saturating_add(SLACK),
            "expected the {SHORT:?} deadline, got {elapsed:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_reset_peer_disconnects_and_the_next_read_reconnects() {
        let faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        faults.add("reset_peer", "downstream", r#"{"timeout":0}"#);
        client.disconnected(INTEGER).await;
        faults.remove("downstream");
        client.other().await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_downstream_black_hole_times_out_and_recovers() {
        let faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        faults.add("timeout", "downstream", r#"{"timeout":0}"#);
        client.timeout().await;
        faults.remove("downstream");
        // Removing a timeout toxic can close its socket. The first caller to
        // notice that close must get Disconnected, with no automatic replay.
        match client.read(TEXT, LONG).await {
            Ok(value) => assert_eq!(value, PlcValue::String("stonecrab".to_owned())),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::Disconnected);
                client.other().await;
            }
        }
        client.expect(INTEGER, &PlcValue::I32(INITIAL)).await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_latency_respects_deadlines_and_discards_a_late_reply() {
        let faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        faults.add("latency", "downstream", r#"{"latency":900,"jitter":0}"#);
        let start = Instant::now();
        client.other().await;
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(800) && elapsed < LONG,
            "latency took {elapsed:?}"
        );
        client.timeout().await;
        // Leave the toxic installed until the delayed Integer reaches the
        // socket, then ask for a String so stale delivery cannot pass.
        tokio::time::sleep(Duration::from_millis(700)).await;
        faults.remove("downstream");
        client.other().await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_slicer_reassembles_every_value_across_chunk_boundaries() {
        let faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        faults.add(
            "slicer",
            "upstream",
            r#"{"average_size":17,"size_variation":2,"delay":1000}"#,
        );
        faults.add(
            "slicer",
            "downstream",
            r#"{"average_size":256,"size_variation":32,"delay":2000}"#,
        );
        let start = Instant::now();
        client.large().await;
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(50) && elapsed < LONG,
            "sliced response took {elapsed:?}"
        );
        faults.remove("upstream");
        faults.remove("downstream");
        client.other().await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_limit_data_mid_chunk_disconnects_and_clears_partial_state() {
        let faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        // The negotiated receive buffer is 8192 bytes. The first full chunk
        // and part of the second reach the driver before the socket closes.
        faults.add("limit_data", "downstream", r#"{"bytes":8500}"#);
        client.disconnected(LARGE).await;
        faults.remove("downstream");
        client.other().await;
        client.large().await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_a_paused_server_times_out_then_answers_a_different_read() {
        let mut faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        faults.pause();
        client.timeout().await;
        faults.resume();
        client.other().await;
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_kill_ends_the_subscription_and_restart_allows_a_new_one() {
        let mut faults = Faults::new();
        let client = Client::connect(MAIN, "read-only").await;
        let mut old = client.subscribe().await;
        faults.kill();
        tokio::time::timeout(LONG, async {
            while let Some(event) = old.recv().await.unwrap() {
                assert_eq!(event.tag().as_str(), "probe");
            }
        })
        .await
        .expect("a lost Publish must end the stream promptly");
        assert_eq!(old.end_reason(), Some(ErrorKind::Disconnected));
        assert!(matches!(
            client.0.state(),
            ConnectionState::Reconnecting { .. }
        ));
        faults.resume();
        client.other().await;
        let fresh = client.subscribe().await;
        assert!(old.recv().await.unwrap().is_none());
        assert_eq!(old.end_reason(), Some(ErrorKind::Disconnected));
        assert_eq!(
            fresh.unsubscribe_and_wait().await.unwrap(),
            stonecrab::LossCounters::default()
        );
        client.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires the disposable OPC UA Toxiproxy harness"]
    async fn interop_opcua_a_lost_write_reply_is_unknown_and_never_replayed_after_restart() {
        const SENT: i32 = 192_837_465;
        let mut faults = Faults::new();
        let client = Client::connect(MAIN, "read-write").await;
        let observer = Client::connect(OBSERVER, "read-only").await;
        // An inferred write resolves and caches all four attributes. The next
        // operation has no prerequisite read whose reply could be lost instead.
        let warm = client.write(INITIAL, LONG).await;
        assert_eq!(warm.confirmed_count(), 1);
        observer.expect(WRITABLE, &PlcValue::I32(INITIAL)).await;
        faults.add("timeout", "downstream", r#"{"timeout":0}"#);
        let start = Instant::now();
        let ambiguous = client.write(SENT, SHORT).await;
        at_deadline(start.elapsed());
        let [result] = ambiguous.results() else {
            panic!("one write result")
        };
        assert_eq!(result.tag().as_str(), "probe");
        assert!(matches!(
            result.outcome(),
            WriteOutcome::Unknown(UnknownReason::TimeoutAfterTransmit)
        ));
        assert!(result.status().is_none());
        observer.expect(WRITABLE, &PlcValue::I32(SENT)).await;
        observer.close().await;

        // Kill before clearing the toxic so the original reply cannot escape.
        faults.kill();
        faults.remove("downstream");
        client.disconnected(INTEGER).await;
        faults.resume();
        // Establish the reset value independently, reconnect the *same* client,
        // then confirm that recovery did not reapply the ambiguous value.
        let observer = Client::connect(OBSERVER, "read-only").await;
        observer.expect(WRITABLE, &PlcValue::I32(INITIAL)).await;
        client.expect(WRITABLE, &PlcValue::I32(INITIAL)).await;
        client.other().await;
        observer.expect(WRITABLE, &PlcValue::I32(INITIAL)).await;
        observer.close().await;
        client.close().await;
    }
}
