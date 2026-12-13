//! Strict server transcripts for structure lookup through the public Read and Write APIs.
use super::*;
use crate::codec::BoundedReader;
use crate::opcua::codec::{DateTime, Identifier, LocalizedText, StatusCode, Variant};
use crate::opcua::generated::browse_result::BrowseResult;
use crate::opcua::generated::node_class::NodeClass;
use crate::opcua::generated::reference_description::ReferenceDescription;
use crate::opcua::generated::response_header::ResponseHeader;
use crate::opcua::responder::{Device, close_response, message, read_results, response_header};
use crate::opcua::service::{decode_service, encode_service};
use crate::opcua::{OpcuaAddress, OpcuaDriver};
use crate::testkit::{FakeClock, FakeTransportFactory, Reaction, Script, Step, block_on_with};
use crate::{Connection, Driver, ReadRequest, ReadResponse, Tag, TagId};

mod write;

const fn id(number: u32) -> NodeId {
    NodeId::numeric(1, number)
}

fn data(value: Scalar) -> DataValue {
    DataValue {
        value: Some(Variant::scalar(value)),
        ..DataValue::default()
    }
}

fn object(encoding: NodeId, body: ExtensionBody) -> DataValue {
    data(Scalar::ExtensionObject(ExtensionObject {
        type_id: ExpandedNodeId::local(encoding),
        body,
    }))
}

fn raw(value: u32) -> DataValue {
    object(
        id(5002),
        ExtensionBody::Raw(UaByteString::new(value.to_le_bytes().to_vec())),
    )
}

fn layout(encoding: NodeId, kind: StructureType, builtin: NodeId) -> Service {
    Service::StructureDefinition {
        default_encoding_id: encoding,
        base_data_type: NodeId::numeric(0, 22),
        structure_type: kind,
        fields: Some(vec![StructureField {
            name: UaString::new("Counter"),
            description: LocalizedText::default(),
            data_type: builtin,
            value_rank: -1,
            array_dimensions: None,
            max_string_length: 0,
            is_optional: false,
        }]),
    }
}

fn schema(kind: NodeId) -> DataValue {
    object(
        NodeId::numeric(0, 122),
        ExtensionBody::Known(Box::new(layout(
            id(5002),
            StructureType::StructureTypeStructure,
            kind,
        ))),
    )
}

fn missing() -> DataValue {
    DataValue {
        status: Some(StatusCode(0x8035_0000)),
        ..DataValue::default()
    }
}

fn expected(value: u32) -> PlcValue {
    PlcValue::Struct(PlcStruct::new(vec![("Counter".to_owned(), PlcValue::U32(value))]).unwrap())
}

enum Reply {
    Read(u32, u32, Vec<DataValue>),
    Attributes(u32, Vec<DataValue>),
    Write(Vec<(u32, DataValue)>),
    LostWrite(Vec<(u32, DataValue)>),
    PendingDefinition,
    Link(u32, u32, Option<u32>),
    BadSequence,
    Close,
    Timeout,
}

impl Reply {
    fn respond(self, request: Service, handle: u32) -> Option<Vec<u8>> {
        let header = ResponseHeader::parse(
            &mut BoundedReader::new(&response_header(handle, 0)),
            Depth::new(),
            394,
        )
        .unwrap();
        let (code, answer) = match self {
            Self::Attributes(node, results) => {
                (634, write::metadata(request, node, results, header))
            }
            Self::Write(values) => return Some(write::acknowledge(request, &values, handle)),
            Self::LostWrite(values) => {
                write::check_write(request, &values);
                return None;
            }
            Self::PendingDefinition => {
                write::check_pending(request);
                return None;
            }
            Self::Read(node, attribute, results) => {
                let Service::ReadRequest {
                    nodes_to_read: Some(queries),
                    ..
                } = request
                else {
                    panic!("expected a Read")
                };
                assert_eq!(queries.len(), results.len());
                for (expected, query) in (node..).zip(&queries) {
                    assert_eq!(query.node_id, id(expected));
                    assert_eq!(query.attribute_id, attribute);
                }
                (
                    634,
                    Service::ReadResponse {
                        response_header: header,
                        results: Some(results),
                        diagnostic_infos: None,
                    },
                )
            }
            Self::Link(source, relation, target) => {
                let Service::BrowseRequest {
                    nodes_to_browse: Some(queries),
                    ..
                } = request
                else {
                    panic!("expected a Browse")
                };
                let [query] = queries.as_slice() else {
                    panic!("one relation")
                };
                let forward = matches!(relation, 38 | 39);
                assert_eq!(query.node_id, id(source));
                assert_eq!(query.reference_type_id, NodeId::numeric(0, relation));
                assert_eq!(
                    query.browse_direction,
                    if forward {
                        BrowseDirection::BrowseDirectionForward
                    } else {
                        BrowseDirection::BrowseDirectionInverse
                    }
                );
                assert!(!query.include_subtypes);
                let (browse_name, node_class) = if relation == 38 {
                    assert_eq!(query.node_class_mask, 1);
                    assert_eq!(query.result_mask, 15);
                    (
                        QualifiedName {
                            namespace_index: 0,
                            name: UaString::new("Default Binary"),
                        },
                        NodeClass::NodeClassObject,
                    )
                } else {
                    (QualifiedName::default(), NodeClass::NodeClassVariable)
                };
                let references = target.map(|number| {
                    vec![ReferenceDescription {
                        reference_type_id: query.reference_type_id.clone(),
                        is_forward: forward,
                        node_id: ExpandedNodeId::local(id(number)),
                        browse_name,
                        display_name: LocalizedText::default(),
                        node_class,
                        type_definition: ExpandedNodeId::local(NodeId::numeric(0, 0)),
                    }]
                });
                (
                    530,
                    Service::BrowseResponse {
                        response_header: header,
                        results: Some(vec![BrowseResult {
                            status_code: StatusCode(0),
                            continuation_point: UaByteString::null(),
                            references,
                        }]),
                        diagnostic_infos: None,
                    },
                )
            }
            Self::BadSequence => return Some(read_results(handle, &[])),
            Self::Close => {
                assert!(matches!(request, Service::CloseSessionRequest { .. }));
                return Some(close_response(handle, 0));
            }
            Self::Timeout => return None,
        };
        Some(encode_service(code, &answer, 65535).unwrap().to_vec())
    }
}

struct Peer {
    clock: FakeClock,
    connection: Box<dyn Connection>,
    remaining: Arc<Mutex<VecDeque<Reply>>>,
}

impl Peer {
    fn new(replies: Vec<Reply>) -> Self {
        Self::connect(replies, "read-only")
    }

    fn connect(replies: Vec<Reply>, access: &str) -> Self {
        let clock = FakeClock::default();
        let factory = FakeTransportFactory::new(clock.clone());
        let server_clock = clock.clone();
        let remaining = Arc::new(Mutex::new(VecDeque::from(replies)));
        let next = Arc::clone(&remaining);
        let mut normal = Device::default().reactor();
        let mut sequence = 43_u32;
        factory.push_script(Script::strict(vec![Step::react(move |bytes| {
            if !bytes.starts_with(b"MSG") {
                return normal(bytes);
            }
            let request = decode_service(bytes.get(24..).unwrap()).unwrap();
            if matches!(
                request,
                Service::CreateSessionRequest { .. } | Service::ActivateSessionRequest { .. }
            ) {
                return normal(bytes);
            }
            let id = u32::from_le_bytes(bytes.get(20..24).unwrap().try_into().unwrap());
            let reply = next
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected metadata request");
            if matches!(reply, Reply::Read(_, 23, _)) {
                server_clock.advance(std::time::Duration::from_millis(1));
            }
            if matches!(reply, Reply::BadSequence) {
                sequence = 1000;
            }
            match reply.respond(request, id) {
                Some(body) => {
                    sequence = sequence.checked_add(1).unwrap();
                    Reaction::Reply(message(sequence, id, 17, 29, &body))
                }
                None => Reaction::Silence,
            }
        })]));
        let driver = OpcuaDriver::new()
            .with_clock(Arc::new(clock.clone()))
            .with_transport_factory(Arc::new(factory));
        let config = driver
            .parse_config(&format!(
                "opcua://fake:4840/path?security-policy=NONE&request-timeout-ms=25&access={access}"
            ))
            .unwrap();
        let connection = block_on_with(&clock, driver.connect(config)).unwrap();
        Self {
            clock,
            connection,
            remaining,
        }
    }

    fn read(&self, count: u32) -> Result<ReadResponse> {
        let mut request = ReadRequest::builder(self.connection.limits());
        for number in 1..=count {
            let tag = Tag::new(
                TagId::new(&format!("tag{number}"))?,
                Arc::new(OpcuaAddress::parse(&format!("ns=1;i={number}"))?),
            );
            request = request.tag(tag);
        }
        block_on_with(&self.clock, self.connection.read(request.build()?))
    }

    fn assert_done(&self) {
        assert!(self.remaining.lock().unwrap().is_empty());
    }
}

fn modern(values: Vec<DataValue>) -> Vec<Reply> {
    vec![
        Reply::Read(1, 13, values),
        Reply::Read(1, 14, vec![data(Scalar::NodeId(id(5001)))]),
        Reply::Read(5001, 23, vec![schema(NodeId::numeric(0, 7))]),
    ]
}

#[test]
// covers: OPCUA-TYPE-EXTENSION-OBJECT, OPCUA-READ-STRUCT-RESOLVE
fn opcua_an_extension_object_with_a_definition_decodes_to_a_structure() {
    let mut first = raw(42);
    first.source_timestamp = Some(DateTime(116_444_736_000_000_000));
    first.status = Some(StatusCode(0x4000_0000));
    let peer = Peer::new(modern(vec![first, data(Scalar::Boolean(true))]));
    let reply = peer.read(2).unwrap();
    let [reading, flag] = reply.items() else {
        panic!("two results")
    };
    assert_eq!(reading.outcome().as_ref().unwrap(), &expected(42));
    assert_eq!(reading.status().unwrap().code(), 0x4000_0000);
    assert_eq!(reading.source_time(), Some(std::time::UNIX_EPOCH));
    assert_eq!(reading.sampled_at(), flag.sampled_at());
    assert_eq!(
        reply.finished_at().duration_since(reading.sampled_at()),
        std::time::Duration::from_millis(1)
    );
    assert_eq!(flag.outcome().as_ref().unwrap(), &PlcValue::Bool(true));
    peer.assert_done();
}

#[test]
// covers: OPCUA-READ-STRUCT-RESOLVE
fn opcua_structure_definitions_are_cached_per_session() {
    for _ in 0..2 {
        let mut script = modern(vec![raw(10), raw(11)]);
        script.push(Reply::Read(1, 13, vec![raw(12)]));
        let peer = Peer::new(script);
        let first = peer.read(2).unwrap();
        let second = peer.read(1).unwrap();
        for (item, number) in first.items().iter().chain(second.items()).zip(10..=12) {
            assert_eq!(item.outcome().as_ref().unwrap(), &expected(number));
        }
        peer.assert_done();
    }
}

#[test]
// covers: OPCUA-READ-STRUCT-RESOLVE
fn opcua_structure_definition_is_read_from_the_data_type_definition_attribute() {
    let mut script = modern(vec![raw(1), data(Scalar::Int32(2))]);
    *script.last_mut().unwrap() = Reply::Read(5001, 23, vec![schema(id(900))]);
    script.extend(modern(vec![raw(3)]));
    let peer = Peer::new(script);
    let reply = peer.read(2).unwrap();
    let [bad, good] = reply.items() else {
        panic!("two results")
    };
    let error = bad.outcome().as_ref().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported(Operation::Read));
    assert!(error.to_string().contains("Counter"));
    assert_eq!(good.outcome().as_ref().unwrap(), &PlcValue::I32(2));
    assert_eq!(
        peer.read(1)
            .unwrap()
            .items()
            .first()
            .unwrap()
            .outcome()
            .as_ref()
            .unwrap(),
        &expected(3)
    );
    peer.assert_done();
}

#[test]
// covers: OPCUA-READ-STRUCT-RESOLVE
fn opcua_structure_definition_falls_back_to_the_legacy_binary_dictionary() {
    let xml = br#"<b:TypeDictionary xmlns:b="http://opcfoundation.org/BinarySchema/" TargetNamespace="urn:samples">
        <b:StructuredType Name="Reading"><b:Field Name="Counter" TypeName="b:UInt32"/></b:StructuredType>
    </b:TypeDictionary>"#;
    let peer = Peer::new(vec![
        Reply::Read(1, 13, vec![raw(91)]),
        Reply::Read(1, 14, vec![data(Scalar::NodeId(id(5001)))]),
        Reply::Read(5001, 23, vec![missing()]),
        Reply::Link(5002, 39, Some(5003)),
        Reply::Read(
            5003,
            13,
            vec![data(Scalar::String(UaString::new("Reading")))],
        ),
        Reply::Link(5003, 47, Some(5004)),
        Reply::Read(
            5004,
            13,
            vec![data(Scalar::ByteString(UaByteString::new(xml.to_vec())))],
        ),
        Reply::Read(1, 13, vec![raw(92)]),
    ]);
    for number in [91, 92] {
        assert_eq!(
            peer.read(1)
                .unwrap()
                .items()
                .first()
                .unwrap()
                .outcome()
                .as_ref()
                .unwrap(),
            &expected(number)
        );
    }
    peer.assert_done();
}

#[test]
// covers: OPCUA-TYPE-EXTENSION-OBJECT
fn opcua_an_extension_object_without_a_definition_keeps_type_id_and_bytes() {
    let mut script = vec![
        Reply::Read(1, 13, vec![raw(50)]),
        Reply::Read(1, 14, vec![missing()]),
        Reply::Link(5002, 39, None),
    ];
    // A missing definition must not poison the cache for later reads.
    script.extend(modern(vec![raw(51)]));
    let peer = Peer::new(script);
    let reply = peer.read(1).unwrap();
    let PlcValue::Struct(fields) = reply.items().first().unwrap().outcome().as_ref().unwrap()
    else {
        panic!("opaque extension");
    };
    assert_eq!(
        fields.get("typeId"),
        Some(&PlcValue::String("ns=1;i=5002".to_owned()))
    );
    assert_eq!(
        fields.get("body"),
        Some(&PlcValue::Bytes(50_u32.to_le_bytes().to_vec()))
    );
    assert_eq!(
        peer.read(1)
            .unwrap()
            .items()
            .first()
            .unwrap()
            .outcome()
            .as_ref()
            .unwrap(),
        &expected(51)
    );
    peer.assert_done();
}

#[test]
fn opcua_incomplete_legacy_references_never_select_an_unrelated_dictionary() {
    let name = || {
        Reply::Read(
            5003,
            13,
            vec![data(Scalar::String(UaString::new("Reading")))],
        )
    };
    for tail in [
        vec![Reply::Read(5003, 13, vec![missing()])],
        vec![Reply::Read(
            5003,
            13,
            vec![data(Scalar::String(UaString::null()))],
        )],
        vec![name(), Reply::Link(5003, 47, None)],
        vec![
            name(),
            Reply::Link(5003, 47, Some(5004)),
            Reply::Read(5004, 13, vec![missing()]),
        ],
    ] {
        let mut script = vec![
            Reply::Read(1, 13, vec![raw(8)]),
            Reply::Read(1, 14, vec![missing()]),
            Reply::Link(5002, 39, Some(5003)),
        ];
        script.extend(tail);
        let peer = Peer::new(script);
        let reply = peer.read(1).unwrap();
        let mut budget = 3;
        let original = opaque(
            &id(5002),
            &UaByteString::new(8_u32.to_le_bytes().to_vec()),
            &mut budget,
        )
        .unwrap();
        assert_eq!(budget, 0);
        assert_eq!(
            reply.items().first().unwrap().outcome().as_ref().unwrap(),
            &original
        );
        peer.assert_done();
    }
}

#[test]
fn opcua_definition_requires_matching_encoding_and_supported_structure_kind() {
    let plain = StructureType::StructureTypeStructure;
    let counter = NodeId::numeric(0, 7);
    let def = |kind| layout(id(5002), kind, counter.clone());
    assert!(Definition::modern(&id(5003), def(plain)).unwrap().is_none());
    assert!(
        Definition::modern(&id(5002), Service::ElementOperand { index: 0 })
            .unwrap()
            .is_none()
    );
    for kind in [
        StructureType::StructureTypeUnion,
        StructureType::StructureTypeUnionWithSubtypedValues,
        StructureType::StructureTypeStructureWithSubtypedValues,
    ] {
        assert_eq!(
            Definition::modern(&id(5002), def(kind)).unwrap_err().kind(),
            ErrorKind::Unsupported(Operation::Read)
        );
    }
    let optional = Definition::modern(
        &id(5002),
        def(StructureType::StructureTypeStructureWithOptionalFields),
    )
    .unwrap()
    .unwrap();
    assert!(optional.optional);
}

#[test]
fn opcua_dictionary_timeout_is_an_operation_failure_without_reissuing_the_value_read() {
    let peer = Peer::new(vec![Reply::Read(1, 13, vec![raw(8)]), Reply::Timeout]);
    let start = crate::Clock::now(&peer.clock);
    let error = peer.read(1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert_eq!(error.diagnostics().operation, Some(Operation::Read));
    assert_eq!(
        crate::Clock::now(&peer.clock).duration_since(start),
        std::time::Duration::from_millis(25)
    );
    peer.assert_done();
}

#[test]
fn opcua_terminal_metadata_failure_ends_the_batch_and_updates_connection_state() {
    let peer = Peer::new(vec![Reply::Read(1, 13, vec![raw(8)]), Reply::BadSequence]);
    let error = peer.read(1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MalformedData);
    assert_eq!(error.diagnostics().operation, Some(Operation::Read));
    assert_eq!(
        peer.connection.state(),
        crate::ConnectionState::Failed(ErrorKind::MalformedData)
    );
    peer.assert_done();
}

#[test]
fn opcua_close_interrupts_pending_structure_metadata_before_timeout() {
    let peer = Peer::new(vec![
        Reply::Read(1, 13, vec![raw(8)]),
        Reply::Timeout,
        Reply::Close,
    ]);
    let start = crate::Clock::now(&peer.clock);
    let request = ReadRequest::builder(peer.connection.limits())
        .tag(Tag::new(
            TagId::new("tag").unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=1").unwrap()),
        ))
        .build()
        .unwrap();
    let mut read = peer.connection.read(request);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(read.as_mut().poll(&mut cx).is_pending());
    assert_eq!(peer.remaining.lock().unwrap().len(), 1);
    let mut close = peer.connection.close();
    assert!(close.as_mut().poll(&mut cx).is_pending());
    let error = block_on_with(&peer.clock, read).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Disconnected);
    assert_eq!(crate::Clock::now(&peer.clock), start);
    block_on_with(&peer.clock, close).unwrap();
    peer.assert_done();
}

#[test]
fn opcua_structure_respects_temporal_conversion_requests() {
    let peer = Peer::new(modern(vec![raw(5), raw(6)]));
    let request = ReadRequest::builder(peer.connection.limits())
        .tag(Tag::new(
            TagId::new("as_time").unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=1;TIME").unwrap()),
        ))
        .tag(Tag::new(
            TagId::new("as_struct").unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=2").unwrap()),
        ))
        .build()
        .unwrap();
    let response = block_on_with(&peer.clock, peer.connection.read(request)).unwrap();
    let [first, second] = response.items() else {
        panic!("expected both items")
    };
    assert_eq!(
        first.outcome().as_ref().unwrap_err().kind(),
        ErrorKind::InvalidDataType
    );
    assert_eq!(second.outcome().as_ref().unwrap(), &expected(6));
    peer.assert_done();
}

#[test]
fn opcua_cancelling_a_pending_metadata_request_stops_the_whole_read() {
    let peer = Peer::new(vec![Reply::Read(1, 13, vec![raw(8)]), Reply::Timeout]);
    let token = CancellationToken::new();
    let request = ReadRequest::builder(peer.connection.limits())
        .tag(Tag::new(
            TagId::new("tag").unwrap(),
            Arc::new(OpcuaAddress::parse("ns=1;i=1").unwrap()),
        ))
        .cancel(token.clone())
        .build()
        .unwrap();
    let mut read = peer.connection.read(request);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(read.as_mut().poll(&mut cx).is_pending());
    peer.assert_done();
    token.cancel();
    let error = block_on_with(&peer.clock, read).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(error.diagnostics().operation, Some(Operation::Read));
}

#[test]
fn opcua_raw_values_preserve_null_and_skip_metadata_for_bad_or_external_values() {
    let mut invalid = raw(1);
    invalid.status = Some(StatusCode(0x8034_0000));
    let remote = |namespace_uri, server_index| {
        data(Scalar::ExtensionObject(ExtensionObject {
            type_id: ExpandedNodeId {
                node_id: id(5002),
                namespace_uri,
                server_index,
            },
            body: ExtensionBody::Raw(UaByteString::new(vec![1])),
        }))
    };
    let peer = Peer::new(vec![Reply::Read(
        1,
        13,
        vec![
            invalid,
            remote(None, Some(4)),
            remote(Some(UaString::new("urn:external")), None),
            object(id(5002), ExtensionBody::Raw(UaByteString::null())),
        ],
    )]);
    let reply = peer.read(4).unwrap();
    let [bad, remote, uri, null] = reply.items() else {
        panic!("four items")
    };
    assert_eq!(
        bad.outcome().as_ref().unwrap_err().kind(),
        ErrorKind::NotFound
    );
    for item in [remote, uri] {
        assert_eq!(
            item.outcome().as_ref().unwrap_err().kind(),
            ErrorKind::Unsupported(Operation::Read)
        );
    }
    let PlcValue::Struct(fields) = null.outcome().as_ref().unwrap() else {
        panic!("opaque null")
    };
    assert_eq!(fields.get("body"), Some(&PlcValue::Null));
    let mut budget = 2;
    assert_eq!(
        opaque(&id(5002), &UaByteString::null(), &mut budget)
            .unwrap_err()
            .kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(budget, 2);
    peer.assert_done();
}

#[test]
fn opcua_structure_cache_replaces_duplicates_evicts_oldest_and_skips_large_keys() {
    let cache = Cache::default();
    let def = || Definition {
        fields: vec![],
        optional: false,
    };
    let large = NodeId {
        namespace: 1,
        identifier: Identifier::String(UaString::new("a".repeat(MAX_KEY_BYTES))),
    };
    cache.remember(&large, def());
    assert!(cache.get(&large).is_none());
    let capacity = u32::try_from(CACHE_ENTRIES).unwrap();
    for n in 0..capacity {
        cache.remember(&id(n), def());
    }
    cache.remember(&id(0), def());
    cache.remember(&id(capacity), def());
    assert!(cache.get(&id(0)).is_some());
    assert!(cache.get(&id(1)).is_none());
    assert!(cache.get(&id(capacity)).is_some());
}
