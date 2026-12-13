//! First-party, policy-None wire constructions independent of the generated codec.
//! Integers follow OPC UA Part 6 little-endian field order; no upstream captures.

use super::library;

pub(super) fn message(
    sequence: u32,
    request: u32,
    channel: u32,
    token: u32,
    payload: &[u8],
) -> Vec<u8> {
    let size = u32::try_from(payload.len())
        .unwrap()
        .checked_add(24)
        .unwrap();
    [
        b"MSGF".to_vec(),
        size.to_le_bytes().to_vec(),
        channel.to_le_bytes().to_vec(),
        token.to_le_bytes().to_vec(),
        sequence.to_le_bytes().to_vec(),
        request.to_le_bytes().to_vec(),
        payload.to_vec(),
    ]
    .concat()
}

pub(super) fn response_header(handle: u32, status: u32) -> Vec<u8> {
    [
        vec![0; 8],
        handle.to_le_bytes().to_vec(),
        status.to_le_bytes().to_vec(),
        vec![0],
        vec![0xFF; 4],
        vec![0, 0, 0],
    ]
    .concat()
}

pub(super) fn read_response(handle: u32, value: i32) -> Vec<u8> {
    [
        vec![1, 0, 0x7A, 2],
        response_header(handle, 0),
        1_i32.to_le_bytes().to_vec(),
        vec![1, 6],
        value.to_le_bytes().to_vec(),
        vec![0xFF; 4],
    ]
    .concat()
}

pub(super) fn service_fault(handle: u32, status: u32) -> Vec<u8> {
    [vec![1, 0, 0x8D, 1], response_header(handle, status)].concat()
}

pub(super) fn server_error(status: u32) -> Vec<u8> {
    [
        b"ERRF".to_vec(),
        16_u32.to_le_bytes().to_vec(),
        status.to_le_bytes().to_vec(),
        vec![0xFF; 4],
    ]
    .concat()
}

pub(super) fn acknowledge(receive: u32, send: u32, message: u32, chunks: u32) -> Vec<u8> {
    [
        b"ACKF".to_vec(),
        28_u32.to_le_bytes().to_vec(),
        vec![0; 4],
        receive.to_le_bytes().to_vec(),
        send.to_le_bytes().to_vec(),
        message.to_le_bytes().to_vec(),
        chunks.to_le_bytes().to_vec(),
    ]
    .concat()
}

pub(super) fn open(sequence: u32, request: u32, channel: u32, payload: &[u8]) -> Vec<u8> {
    let uri = b"http://opcfoundation.org/UA/SecurityPolicy#None";
    let body = [
        channel.to_le_bytes().to_vec(),
        i32::try_from(uri.len()).unwrap().to_le_bytes().to_vec(),
        uri.to_vec(),
        vec![0xFF; 8],
        sequence.to_le_bytes().to_vec(),
        request.to_le_bytes().to_vec(),
        payload.to_vec(),
    ]
    .concat();
    [
        b"OPNF".to_vec(),
        u32::try_from(body.len().checked_add(8).unwrap())
            .unwrap()
            .to_le_bytes()
            .to_vec(),
        body,
    ]
    .concat()
}

pub(super) fn open_response(
    sequence: u32,
    request: u32,
    channel: u32,
    token: u32,
    lifetime: u32,
    status: u32,
) -> Vec<u8> {
    let body = [
        vec![1, 0, 0xC1, 1],
        response_header(request, status),
        vec![0; 4],
        channel.to_le_bytes().to_vec(),
        token.to_le_bytes().to_vec(),
        1000_i64.to_le_bytes().to_vec(),
        lifetime.to_le_bytes().to_vec(),
        12_i32.to_le_bytes().to_vec(),
        b"server-nonce".to_vec(),
    ]
    .concat();
    open(sequence, request, channel, &body)
}

fn string(value: &str) -> Vec<u8> {
    [
        i32::try_from(value.len()).unwrap().to_le_bytes().to_vec(),
        value.as_bytes().to_vec(),
    ]
    .concat()
}

pub(super) fn create_response(handle: u32, timeout: f64, status: u32) -> Vec<u8> {
    let application = [
        string("urn:peer"),
        string("urn:peer:product"),
        vec![0],
        vec![0; 4],
        vec![0xFF; 8],
        vec![0xFF; 4],
    ]
    .concat();
    let endpoint = [
        string("opc.tcp://fake:4840/path"),
        application,
        vec![0xFF; 4],
        1_u32.to_le_bytes().to_vec(),
        string("http://opcfoundation.org/UA/SecurityPolicy#None"),
        1_i32.to_le_bytes().to_vec(),
        string("anonymous-policy"),
        vec![0; 4],
        vec![0xFF; 12],
        string("http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary"),
        vec![0],
    ]
    .concat();
    [
        vec![1, 0, 0xD0, 1],
        response_header(handle, status),
        vec![0, 123],
        vec![0, 77],
        timeout.to_le_bytes().to_vec(),
        string("session-nonce"),
        vec![0xFF; 4],
        1_i32.to_le_bytes().to_vec(),
        endpoint,
        vec![0xFF; 4],
        vec![0xFF; 8],
        vec![0; 4],
    ]
    .concat()
}

pub(super) fn activate_response(handle: u32, status: u32) -> Vec<u8> {
    [
        vec![1, 0, 0xD6, 1],
        response_header(handle, status),
        string("activated-nonce"),
        vec![0xFF; 8],
    ]
    .concat()
}

pub(super) fn close_response(handle: u32, status: u32) -> Vec<u8> {
    [vec![1, 0, 0xDC, 1], response_header(handle, status)].concat()
}

pub(super) fn read_results(handle: u32, values: &[Vec<u8>]) -> Vec<u8> {
    [
        vec![1, 0, 0x7A, 2],
        response_header(handle, 0),
        i32::try_from(values.len()).unwrap().to_le_bytes().to_vec(),
        values.concat(),
        vec![0xFF; 4],
    ]
    .concat()
}

pub(super) fn int32_value(value: i32, status: u32) -> Vec<u8> {
    [
        vec![3, 6],
        value.to_le_bytes().to_vec(),
        status.to_le_bytes().to_vec(),
    ]
    .concat()
}

#[derive(Debug, Clone, Copy)]
enum Fault {
    Timeout,
    Disconnect,
    Exception,
}

#[derive(Debug, Default)]
struct State {
    reads: u32,
    values: std::collections::BTreeMap<u32, i32>,
    unknown: bool,
    faults: std::collections::VecDeque<Fault>,
}

/// First-party policy-None session/read responder, independent of generated codecs.
#[derive(Debug, Clone, Default)]
pub(super) struct Device(std::sync::Arc<std::sync::Mutex<State>>);

impl Device {
    pub(super) fn reads(&self) -> u32 {
        self.0.lock().unwrap().reads
    }
    pub(super) fn unknown_after_transmit(&self) {
        self.0.lock().unwrap().unknown = true;
    }
    pub(super) fn timeout(&self) {
        self.0.lock().unwrap().faults.push_back(Fault::Timeout);
    }
    pub(super) fn disconnect(&self) {
        self.0.lock().unwrap().faults.push_back(Fault::Disconnect);
    }
    pub(super) fn exception(&self) {
        self.0.lock().unwrap().faults.push_back(Fault::Exception);
    }

    pub(super) fn reactor(
        &self,
    ) -> impl FnMut(&[u8]) -> library::testkit::Reaction + Send + 'static + use<> {
        let device = self.clone();
        let mut sequence = 41_u32;
        let mut monitored: Option<MonitoredItem> = None;
        move |bytes| {
            use library::{ByteOrder, codec::BoundedReader, testkit::Reaction};
            let little = ByteOrder::LittleEndian;
            if bytes.starts_with(b"HEL") {
                return Reaction::Reply(acknowledge(65535, 65535, 0, 0));
            }
            if bytes.starts_with(b"OPN") {
                return Reaction::Reply(open_response(41, 1, 17, 29, 120_000, 0));
            }
            if bytes.starts_with(b"CLO") {
                return Reaction::Silence;
            }
            let mut reader = BoundedReader::new(bytes);
            reader.read_bytes(20, 20).expect("MSG header");
            let request = reader.read_u32(little).expect("request id");
            assert_eq!(reader.read_u8().expect("type encoding"), 1);
            assert_eq!(reader.read_u8().expect("type namespace"), 0);
            let service = reader.read_u16(little).expect("service id");
            let body = match service {
                461 => create_response(request, 120_000.0, 0),
                467 => activate_response(request, 0),
                473 => {
                    device.0.lock().unwrap().faults.clear();
                    close_response(request, 0)
                }
                // The contract fixture browses a leaf. A single Good result has
                // a null continuation, no references and no diagnostic info.
                527 => [
                    vec![1, 0, 0x12, 2],
                    response_header(request, 0),
                    1_i32.to_le_bytes().to_vec(),
                    0_u32.to_le_bytes().to_vec(),
                    (-1_i32).to_le_bytes().to_vec(),
                    vec![0; 8],
                ]
                .concat(),
                631 => {
                    let mut state = device.0.lock().unwrap();
                    state.reads = state.reads.saturating_add(1);
                    let fault = state.faults.pop_front();
                    drop(state);
                    match fault {
                        Some(Fault::Timeout) => return Reaction::Silence,
                        Some(Fault::Disconnect) => return Reaction::Close,
                        Some(Fault::Exception) => service_fault(request, 0x8001_0000),
                        None => {
                            reader
                                .read_bytes(29, 29)
                                .expect("request header with short token");
                            reader.read_bytes(12, 12).expect("maxAge and timestamps");
                            let count = reader.read_i32(little).expect("node count");
                            let mut values = Vec::new();
                            for _ in 0..count {
                                let node = match reader.read_u8().expect("node encoding") {
                                    0 => u32::from(reader.read_u8().expect("node id")),
                                    1 => {
                                        reader.read_u8().expect("namespace");
                                        u32::from(reader.read_u16(little).expect("node id"))
                                    }
                                    2 => {
                                        reader.read_u16(little).expect("namespace");
                                        reader.read_u32(little).expect("node id")
                                    }
                                    _ => panic!("fixture uses numeric nodes"),
                                };
                                let attribute = reader.read_u32(little).expect("attribute");
                                for prefix in 0..2 {
                                    if prefix == 1 {
                                        reader.read_u16(little).expect("encoding namespace");
                                    }
                                    let length = reader.read_i32(little).expect("string length");
                                    if length >= 0 {
                                        reader
                                            .read_bytes(usize::try_from(length).unwrap(), 8192)
                                            .expect("string");
                                    }
                                }
                                if node == 65535 {
                                    values.push(
                                        [vec![2], 0x8034_0000_u32.to_le_bytes().to_vec()].concat(),
                                    );
                                } else {
                                    values.push(match attribute {
                                        14 => vec![1, 17, 0, 6],
                                        15 => {
                                            [vec![1, 6], (-1_i32).to_le_bytes().to_vec()].concat()
                                        }
                                        16 => vec![1, 0x87, 0, 0, 0, 0],
                                        17 => vec![1, 3, 3],
                                        13 => int32_value(
                                            device
                                                .0
                                                .lock()
                                                .unwrap()
                                                .values
                                                .get(&node)
                                                .copied()
                                                .unwrap_or_else(|| i32::try_from(node).unwrap()),
                                            0,
                                        ),
                                        _ => panic!("unexpected attribute"),
                                    });
                                }
                            }
                            reader.expect_eof().expect("end of read");
                            read_results(request, &values)
                        }
                    }
                }
                673 => {
                    reader
                        .read_bytes(29, 29)
                        .expect("request header with short token");
                    let count = reader.read_i32(little).expect("write count");

                    for _ in 0..count {
                        let node = match reader.read_u8().unwrap() {
                            0 => u32::from(reader.read_u8().unwrap()),
                            1 => {
                                reader.read_u8().unwrap();
                                u32::from(reader.read_u16(little).unwrap())
                            }
                            2 => {
                                reader.read_u16(little).unwrap();
                                reader.read_u32(little).unwrap()
                            }
                            _ => panic!("fixture uses numeric writes"),
                        };
                        assert_eq!(reader.read_u32(little).unwrap(), 13);
                        assert_eq!(reader.read_i32(little).unwrap(), -1);
                        assert_eq!(reader.read_u8().unwrap(), 1);
                        assert_eq!(reader.read_u8().unwrap(), 6);
                        let value = reader.read_i32(little).unwrap();
                        device.0.lock().unwrap().values.insert(node, value);
                    }
                    reader.expect_eof().unwrap();
                    let mut state = device.0.lock().unwrap();
                    if std::mem::take(&mut state.unknown) {
                        return Reaction::Silence;
                    }
                    drop(state);
                    write_response(request, &vec![0; usize::try_from(count).unwrap()])
                }
                787 | 751 | 826 | 847 => {
                    if service == 826
                        && let Some(fault) = device.0.lock().unwrap().faults.pop_front()
                    {
                        assert!(matches!(fault, Fault::Disconnect));
                        return Reaction::Close;
                    }
                    // This peer sends a single notification. Cyclic re-reporting must
                    // continue on the client's clock while a later Publish waits.
                    if service == 826 && monitored.as_ref().is_some_and(|item| item.sent) {
                        return Reaction::Silence;
                    }
                    reader
                        .read_bytes(29, 29)
                        .expect("request header with short token");
                    subscription_response(request, service, &mut reader, &mut monitored)
                }
                _ => panic!("unexpected service {service}"),
            };
            sequence = sequence.checked_add(1).expect("sequence");
            Reaction::Reply(message(sequence, request, 17, 29, &body))
        }
    }
}

struct MonitoredItem {
    node: u16,
    handle: u32,
    fields: Vec<String>,
    sent: bool,
}

impl MonitoredItem {
    fn read(reader: &mut library::codec::BoundedReader<'_>) -> Self {
        use library::ByteOrder::LittleEndian as LE;
        assert_eq!(reader.read_bytes(2, 2).unwrap(), [1, 2], "ns=2 numeric");
        let node = reader.read_u16(LE).unwrap();
        let attribute = reader.read_u32(LE).unwrap();
        reader.read_bytes(10, 10).expect("range and encoding");
        assert_eq!(reader.read_u32(LE).unwrap(), 2, "Reporting");
        let handle = reader.read_u32(LE).unwrap();
        let sampling = reader.read_f64(LE).unwrap();
        let fields = if node == 100 {
            assert_eq!(attribute, 12, "EventNotifier");
            assert_eq!(sampling.to_bits(), 0_f64.to_bits());
            event_filter(reader)
        } else {
            assert!(matches!(node, 42 | 65535));
            assert_eq!(attribute, 13, "Value");
            assert_eq!(reader.read_bytes(3, 3).unwrap(), [0; 3], "null filter");
            Vec::new()
        };
        reader.read_bytes(5, 5).expect("queue and discard flag");
        Self {
            node,
            handle,
            fields,
            sent: false,
        }
    }

    fn notification(&self) -> (u16, Vec<u8>) {
        if self.fields.is_empty() {
            return (
                811,
                [
                    1_i32.to_le_bytes().to_vec(),
                    self.handle.to_le_bytes().to_vec(),
                    int32_value(42, 0),
                    (-1_i32).to_le_bytes().to_vec(),
                ]
                .concat(),
            );
        }
        // Multiple events for the same client handle in one EventNotificationList.
        // One extra field spoils just the third event.
        let mut out = 4_i32.to_le_bytes().to_vec();
        for severity in 1_u16..=4 {
            out.extend(self.handle.to_le_bytes());
            let extra = severity == 3;
            out.extend(if extra { 3_i32 } else { 2_i32 }.to_le_bytes());
            for field in &self.fields {
                match field.as_str() {
                    "Severity" => {
                        out.push(5);
                        out.extend(severity.to_le_bytes());
                    }
                    "SourceName" => {
                        out.push(12);
                        out.extend(string("line-a"));
                    }
                    _ => panic!("unexpected event field {field}"),
                }
            }
            if extra {
                out.push(0); // Null Variant
            }
        }
        (916, out)
    }
}

// Parse the peer's binary select clauses independently of the generated codec.
fn event_filter(reader: &mut library::codec::BoundedReader<'_>) -> Vec<String> {
    use library::ByteOrder::LittleEndian as LE;
    assert_eq!(
        reader.read_bytes(5, 5).unwrap(),
        [1, 0, 0xd7, 2, 1],
        "binary EventFilter"
    );
    let len = usize::try_from(reader.read_i32(LE).unwrap()).unwrap();
    let mut filter = library::codec::BoundedReader::new(reader.read_bytes(len, 1024).unwrap());
    assert_eq!(filter.read_i32(LE).unwrap(), 2);
    let mut fields = Vec::new();
    for _ in 0..2 {
        assert_eq!(
            filter.read_bytes(4, 4).unwrap(),
            [1, 0, 0xf9, 7],
            "BaseEventType"
        );
        assert_eq!(filter.read_i32(LE).unwrap(), 1, "single-name browse path");
        assert_eq!(filter.read_u16(LE).unwrap(), 0, "namespace zero");
        let width = usize::try_from(filter.read_i32(LE).unwrap()).unwrap();
        fields.push(
            std::str::from_utf8(filter.read_bytes(width, 128).unwrap())
                .unwrap()
                .to_owned(),
        );
        assert_eq!(filter.read_u32(LE).unwrap(), 13, "Value");
        assert_eq!(filter.read_i32(LE).unwrap(), -1, "null range");
    }
    assert_eq!(filter.read_i32(LE).unwrap(), 0, "empty where clause");
    filter.expect_eof().unwrap();
    fields
}

// One subscription per session for the public contract. Use the client's
// actual handle for the accepted item, even when a refused node precedes it.
fn subscription_response(
    request: u32,
    service: u16,
    reader: &mut library::codec::BoundedReader<'_>,
    monitored: &mut Option<MonitoredItem>,
) -> Vec<u8> {
    use library::ByteOrder::LittleEndian as LE;
    const ID: u32 = 9;
    let mut body = [
        vec![1, 0],
        service.checked_add(3).unwrap().to_le_bytes().to_vec(),
        response_header(request, 0),
    ]
    .concat();
    match service {
        787 => {
            assert!(monitored.is_none(), "previous subscription still active");
            body.extend(ID.to_le_bytes());
            body.extend(50_f64.to_le_bytes());
            body.extend(12000_u32.to_le_bytes());
            body.extend(5_u32.to_le_bytes());
        }
        751 => {
            assert_eq!(reader.read_u32(LE).unwrap(), ID);
            assert_eq!(reader.read_u32(LE).unwrap(), 2, "both timestamps");
            let count = reader.read_i32(LE).unwrap();
            assert!(matches!(count, 1 | 2));
            body.extend(count.to_le_bytes());
            for _ in 0..count {
                let item = MonitoredItem::read(reader);
                let node = item.node;
                if node == 65535 {
                    body.extend(0x8034_0000_u32.to_le_bytes());
                } else {
                    assert!(monitored.replace(item).is_none());
                    body.extend(0_u32.to_le_bytes());
                }
                body.extend(u32::from(node).to_le_bytes());
                body.extend(50_f64.to_le_bytes());
                body.extend(1_u32.to_le_bytes());
                body.extend([0; 3]); // no filter result
            }
            reader.expect_eof().unwrap();
            body.extend((-1_i32).to_le_bytes());
        }
        826 => {
            let item = monitored.as_mut().expect("active monitored item");
            item.sent = true;
            let (encoding, notification) = item.notification();
            body.extend(ID.to_le_bytes());
            body.extend([0; 5]); // no available sequences, no more notifications
            body.extend(1_u32.to_le_bytes());
            body.extend(12_i64.to_le_bytes());
            body.extend(1_i32.to_le_bytes());
            body.extend([1, 0]);
            body.extend(encoding.to_le_bytes());
            body.push(1);
            body.extend(i32::try_from(notification.len()).unwrap().to_le_bytes());
            body.extend(notification);
            body.extend(0_i32.to_le_bytes());
            body.extend((-1_i32).to_le_bytes());
        }
        847 => {
            assert_eq!(reader.read_i32(LE).unwrap(), 1);
            assert_eq!(reader.read_u32(LE).unwrap(), ID);
            reader.expect_eof().unwrap();
            monitored.take().expect("deleting a live subscription");
            body.extend(1_i32.to_le_bytes());
            body.extend(0_u32.to_le_bytes());
            body.extend((-1_i32).to_le_bytes());
        }
        _ => panic!("unexpected subscription service {service}"),
    }
    body
}

pub(super) fn write_response(handle: u32, statuses: &[u32]) -> Vec<u8> {
    [
        vec![1, 0, 0xA4, 2],
        response_header(handle, 0),
        i32::try_from(statuses.len())
            .unwrap()
            .to_le_bytes()
            .to_vec(),
        statuses
            .iter()
            .flat_map(|status| status.to_le_bytes())
            .collect(),
        vec![0xFF; 4],
    ]
    .concat()
}
