//! Public Write API transcripts with independent checks of every sent item.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-WRITE-STRUCT

use super::*;
use crate::opcua::responder::write_response;
use crate::{UnknownReason, WriteOutcome, WriteRequest, WriteResponse, WriteResult};

pub(super) fn metadata(
    request: Service,
    node: u32,
    results: Vec<DataValue>,
    header: ResponseHeader,
) -> Service {
    let Service::ReadRequest {
        nodes_to_read: Some(queries),
        ..
    } = request
    else {
        panic!("expected a variable metadata read");
    };
    assert_eq!(queries.len(), 4);
    for (query, attribute) in queries.iter().zip([14, 15, 16, 17]) {
        assert_eq!(query.node_id, id(node));
        assert_eq!(query.attribute_id, attribute);
        assert_eq!(query.index_range, UaString::null());
        assert_eq!(query.data_encoding, QualifiedName::default());
    }
    Service::ReadResponse {
        response_header: header,
        results: Some(results),
        diagnostic_infos: None,
    }
}

pub(super) fn check_write(request: Service, expected: &[(u32, DataValue)]) {
    let Service::WriteRequest {
        nodes_to_write: Some(nodes),
        ..
    } = request
    else {
        panic!("expected a WriteRequest");
    };
    assert_eq!(nodes.len(), expected.len());
    for (node, (number, value)) in nodes.iter().zip(expected) {
        assert_eq!(node.node_id, id(*number));
        assert_eq!(node.attribute_id, 13);
        assert_eq!(node.index_range, UaString::null());
        assert_eq!(&node.value, value);
    }
}

pub(super) fn acknowledge(request: Service, expected: &[(u32, DataValue)], handle: u32) -> Vec<u8> {
    check_write(request, expected);
    write_response(handle, &vec![0; expected.len()])
}

pub(super) fn check_pending(request: Service) {
    let Service::ReadRequest {
        nodes_to_read: Some(nodes),
        ..
    } = request
    else {
        panic!("only a metadata lookup may be in flight");
    };
    let [query] = nodes.as_slice() else {
        panic!("one type definition")
    };
    assert_eq!(query.node_id, id(5001));
    assert_eq!(query.attribute_id, 23);
}

fn variable(node: u32, declared: DataValue, rank: i32, access: u8) -> Reply {
    Reply::Attributes(
        node,
        vec![
            declared,
            data(Scalar::Int32(rank)),
            DataValue::default(),
            data(Scalar::Byte(access)),
        ],
    )
}

fn writable() -> Reply {
    variable(1, data(Scalar::NodeId(id(5001))), -1, 3)
}

fn definition() -> Reply {
    Reply::Read(5001, 23, vec![schema(NodeId::numeric(0, 7))])
}

fn tag(name: &str, address: &str) -> Tag {
    Tag::new(
        TagId::new(name).unwrap(),
        Arc::new(OpcuaAddress::parse(address).unwrap()),
    )
}

impl Peer {
    fn writer(replies: Vec<Reply>) -> Self {
        Self::connect(replies, "read-write")
    }

    fn write(&self, value: PlcValue) -> Result<WriteResponse> {
        let request = WriteRequest::builder(self.connection.limits())
            .item(tag("sample", "ns=1;i=1"), value)
            .build()?;
        block_on_with(&self.clock, self.connection.write(request))
    }
}

fn rejection(item: &WriteResult, expected: ErrorKind) -> String {
    let WriteOutcome::Rejected(error) = item.outcome() else {
        panic!("expected a local rejection, got {item:?}");
    };
    assert_eq!(error.kind(), expected);
    assert!(item.status().is_none());
    error.error().to_string()
}

#[test]
// covers: OPCUA-WRITE-STRUCT
fn opcua_a_structure_value_is_encoded_into_an_extension_object() {
    let mut service = layout(
        id(5002),
        StructureType::StructureTypeStructureWithOptionalFields,
        NodeId::numeric(0, 7),
    );
    let Service::StructureDefinition {
        fields: Some(fields),
        ..
    } = &mut service
    else {
        panic!("expected a structure layout");
    };
    fields.push(StructureField {
        name: UaString::new("Label"),
        description: LocalizedText::default(),
        data_type: NodeId::numeric(0, 12),
        value_rank: -1,
        array_dimensions: None,
        max_string_length: 8,
        is_optional: true,
    });
    let schema = object(
        NodeId::numeric(0, 122),
        ExtensionBody::Known(Box::new(service)),
    );
    let body = |bytes| object(id(5002), ExtensionBody::Raw(UaByteString::new(bytes)));
    // Optional flags, Counter, then the UTF-8 Label with its Int32 byte count.
    let first = body(vec![
        1, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 2, 0, 0, 0, 0xC2, 0xB5,
    ]);
    let second = body(vec![0, 0, 0, 0, 42, 0, 0, 0]);
    let peer = Peer::writer(vec![
        writable(),
        Reply::Read(5001, 23, vec![schema]),
        Reply::Write(vec![(1, first)]),
        Reply::Write(vec![(1, second.clone())]),
        Reply::Read(1, 13, vec![second]),
    ]);
    let reversed = PlcStruct::new(vec![
        ("Label".to_owned(), PlcValue::String("µ".to_owned())),
        ("Counter".to_owned(), PlcValue::U32(0x1234_5678)),
    ])
    .unwrap();
    for input in [PlcValue::Struct(reversed), expected(42)] {
        let response = peer.write(input).unwrap();
        let [result] = response.results() else {
            panic!("one result")
        };
        assert!(matches!(result.outcome(), WriteOutcome::Confirmed));
        assert_eq!(result.status().unwrap().code(), 0);
    }
    let response = peer.read(1).unwrap();
    assert_eq!(
        response
            .items()
            .first()
            .unwrap()
            .outcome()
            .as_ref()
            .unwrap(),
        &expected(42)
    );
    peer.assert_done();
}

#[test]
// covers: OPCUA-WRITE-STRUCT
fn opcua_a_structure_with_an_unknown_field_is_a_per_item_error() {
    let peer = Peer::writer(vec![
        writable(),
        definition(),
        Reply::Write(vec![(2, data(Scalar::Int32(-4)))]),
        // Failed validation must not associate a writable target with a layout.
        writable(),
        definition(),
    ]);
    let unknown = PlcStruct::new(vec![
        ("Counter".to_owned(), PlcValue::U32(13)),
        ("Extra".to_owned(), PlcValue::Bool(true)),
    ])
    .unwrap();
    let request = WriteRequest::builder(peer.connection.limits())
        .item(tag("bad", "ns=1;i=1"), PlcValue::Struct(unknown))
        .item(tag("good", "ns=1;i=2;DINT"), PlcValue::I32(-4))
        .build()
        .unwrap();
    let response = block_on_with(&peer.clock, peer.connection.write(request)).unwrap();
    let [bad, good] = response.results() else {
        panic!("expected both results")
    };
    assert_eq!(bad.tag().as_str(), "bad");
    assert!(rejection(bad, ErrorKind::InvalidDataType).contains("Extra"));
    assert_eq!(good.tag().as_str(), "good");
    assert!(matches!(good.outcome(), WriteOutcome::Confirmed));
    let response = peer
        .write(PlcValue::Struct(PlcStruct::new(vec![]).unwrap()))
        .unwrap();
    let missing = rejection(
        response.results().first().unwrap(),
        ErrorKind::InvalidDataType,
    );
    assert!(missing.contains("Counter"));
    peer.assert_done();
}

#[test]
fn opcua_a_lost_structure_write_reply_is_unknown_after_one_transmission() {
    let peer = Peer::writer(vec![
        writable(),
        definition(),
        Reply::LostWrite(vec![(1, raw(17))]),
    ]);
    let response = peer.write(expected(17)).unwrap();
    assert!(matches!(
        response.results().first().unwrap().outcome(),
        WriteOutcome::Unknown(UnknownReason::TimeoutAfterTransmit)
    ));
    peer.assert_done();
}

#[test]
fn indexed_or_typed_addresses_cannot_reuse_a_cached_scalar_structure() {
    let peer = Peer::writer(vec![
        writable(),
        definition(),
        Reply::Write(vec![(1, raw(2))]),
    ]);
    assert_eq!(peer.write(expected(2)).unwrap().confirmed_count(), 1);
    for address in ["ns=1;i=1[0]", "ns=1;i=1;DINT"] {
        let error = WriteRequest::builder(peer.connection.limits())
            .item(tag("sample", address), expected(3))
            .build()
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    }
    peer.assert_done();
}

fn assert_refusal(script: Vec<Reply>, kind: ErrorKind) {
    let peer = Peer::writer(script);
    let response = peer.write(expected(1)).unwrap();
    rejection(response.results().first().unwrap(), kind);
    peer.assert_done();
}

#[test]
fn a_write_requires_scalar_access_and_a_custom_variable_type_before_any_definition_read() {
    let declared = data(Scalar::NodeId(id(5001)));
    assert_refusal(
        vec![variable(1, declared.clone(), -1, 1)],
        ErrorKind::AccessDenied,
    );
    assert_refusal(
        vec![variable(1, declared, 1, 3)],
        ErrorKind::InvalidDataType,
    );
    for absent in [missing(), data(Scalar::NodeId(NodeId::numeric(0, 22)))] {
        assert_refusal(
            vec![variable(1, absent, -1, 3)],
            ErrorKind::Unsupported(Operation::Write),
        );
    }
}

#[test]
fn a_cached_read_layout_never_authorizes_a_write_or_skips_the_access_check() {
    let mut script = modern(vec![raw(5)]);
    script.push(variable(1, data(Scalar::NodeId(id(5001))), -1, 1));
    let peer = Peer::writer(script);
    let read = peer.read(1).unwrap();
    assert_eq!(
        read.items().first().unwrap().outcome().as_ref().unwrap(),
        &expected(5)
    );
    let response = peer.write(expected(6)).unwrap();
    rejection(response.results().first().unwrap(), ErrorKind::AccessDenied);
    peer.assert_done();
}

#[test]
fn a_writable_layout_never_authorizes_another_variable_with_the_same_type() {
    let peer = Peer::writer(vec![
        writable(),
        definition(),
        variable(2, data(Scalar::NodeId(id(5001))), -1, 1),
        Reply::Write(vec![(1, raw(7))]),
    ]);
    let request = WriteRequest::builder(peer.connection.limits())
        .item(tag("allowed", "ns=1;i=1"), expected(7))
        .item(tag("denied", "ns=1;i=2"), expected(8))
        .build()
        .unwrap();
    let response = block_on_with(&peer.clock, peer.connection.write(request)).unwrap();
    let [first, second] = response.results() else {
        panic!("two outcomes")
    };
    assert!(matches!(first.outcome(), WriteOutcome::Confirmed));
    rejection(second, ErrorKind::AccessDenied);
    peer.assert_done();
}

#[test]
fn a_write_refuses_namespace_zero_encodings_unions_and_custom_field_types() {
    let plain = StructureType::StructureTypeStructure;
    let builtin = NodeId::numeric(0, 7);
    for service in [
        layout(NodeId::numeric(0, 0), plain, builtin.clone()),
        layout(NodeId::numeric(0, 122), plain, builtin.clone()),
        layout(id(5002), StructureType::StructureTypeUnion, builtin),
        layout(id(5002), plain, id(5009)),
    ] {
        let definition = object(
            NodeId::numeric(0, 122),
            ExtensionBody::Known(Box::new(service)),
        );
        assert_refusal(
            vec![writable(), Reply::Read(5001, 23, vec![definition])],
            ErrorKind::Unsupported(Operation::Write),
        );
    }
}

fn legacy(xml: &[u8]) -> Vec<Reply> {
    vec![
        writable(),
        Reply::Read(5001, 23, vec![missing()]),
        Reply::Link(5001, 38, Some(5002)),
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
    ]
}

#[test]
fn legacy_writes_find_the_default_binary_encoding_without_reading_the_variable_value() {
    let xml = br#"<b:TypeDictionary xmlns:b="http://opcfoundation.org/BinarySchema/">
        <b:StructuredType Name="Reading"><b:Field Name="Counter" TypeName="b:UInt32"/></b:StructuredType>
    </b:TypeDictionary>"#;
    let mut script = legacy(xml);
    script.push(Reply::Write(vec![(1, raw(90))]));
    let peer = Peer::writer(script);
    assert_eq!(peer.write(expected(90)).unwrap().confirmed_count(), 1);
    peer.assert_done();
}

#[test]
fn unresolved_or_unusable_dictionaries_produce_write_errors_without_transmission() {
    let unsupported = ErrorKind::Unsupported(Operation::Write);
    assert_refusal(
        vec![
            writable(),
            Reply::Read(5001, 23, vec![missing()]),
            Reply::Link(5001, 38, None),
        ],
        unsupported,
    );
    assert_refusal(
        vec![
            writable(),
            Reply::Read(5001, 23, vec![missing()]),
            Reply::Link(5001, 38, Some(5002)),
            Reply::Link(5002, 39, None),
        ],
        unsupported,
    );
    let unsupported_type = br#"<b:TypeDictionary xmlns:b="http://opcfoundation.org/BinarySchema/">
        <b:StructuredType Name="Reading"><b:Field Name="Counter" TypeName="b:DateTime"/></b:StructuredType>
    </b:TypeDictionary>"#;
    assert_refusal(legacy(unsupported_type), unsupported);
    assert_refusal(legacy(b"<broken"), ErrorKind::MalformedData);
}

#[test]
fn timeout_during_write_metadata_fails_the_operation_before_transmission() {
    let peer = Peer::writer(vec![writable(), Reply::PendingDefinition]);
    let error = peer.write(expected(3)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert_eq!(error.diagnostics().operation, Some(Operation::Write));
    peer.assert_done();
}

#[test]
fn cancellation_or_close_interrupts_write_metadata_before_transmission() {
    for closing in [false, true] {
        let mut script = vec![writable(), Reply::PendingDefinition];
        if closing {
            script.push(Reply::Close);
        }
        let peer = Peer::writer(script);
        let start = crate::Clock::now(&peer.clock);
        let token = CancellationToken::new();
        let request = WriteRequest::builder(peer.connection.limits())
            .item(tag("sample", "ns=1;i=1"), expected(5))
            .cancel(token.clone())
            .build()
            .unwrap();
        let mut send = peer.connection.write(request);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(send.as_mut().poll(&mut cx).is_pending());
        assert_eq!(peer.remaining.lock().unwrap().len(), usize::from(closing));
        if closing {
            let mut close = peer.connection.close();
            assert!(close.as_mut().poll(&mut cx).is_pending());
            let error = block_on_with(&peer.clock, send).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Disconnected);
            block_on_with(&peer.clock, close).unwrap();
        } else {
            token.cancel();
            let error = block_on_with(&peer.clock, send).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Cancelled);
            assert_eq!(error.diagnostics().operation, Some(Operation::Write));
        }
        assert_eq!(crate::Clock::now(&peer.clock), start);
        peer.assert_done();
    }
}

#[test]
fn structure_envelope_budget_is_atomic_and_exact_for_the_complete_variant() {
    let cache = Cache::default();
    let encoding = id(5002);
    let variable = id(1);
    let service = layout(
        encoding.clone(),
        StructureType::StructureTypeStructure,
        NodeId::numeric(0, 7),
    );
    let definition = Definition::modern(&encoding, service).unwrap().unwrap();
    let layout = Arc::new(Layout::new(
        encoding.clone(),
        definition,
        Some(variable.clone()),
    ));
    let PlcValue::Struct(value) = expected(73) else {
        panic!("expected a structure");
    };
    // One Variant byte, four NodeId bytes, binary flag, length and Counter.
    for limit in [9, 13] {
        let mut budget = Budget::new(limit);
        let error = cache
            .encode(Arc::clone(&layout), &value, &mut budget)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ResourceLimit);
        assert_eq!(budget.remaining_bytes(), limit);
        budget.charge_nodes(PlcStruct::MAX_NODES).unwrap();
        assert!(cache.get(&encoding).is_none());
        assert!(cache.writable(&variable).is_none());
    }
    let mut budget = Budget::new(14);
    let variant = cache.encode(layout, &value, &mut budget).unwrap();
    assert_eq!(variant.length_in_bytes(Depth::new()).unwrap(), 14);
    assert_eq!(budget.remaining_bytes(), 0);
    assert!(cache.writable(&variable).is_some());
    assert!(cache.get(&encoding).is_some());
}

#[test]
fn failed_write_metadata_does_not_leave_a_connected_session() {
    let peer = Peer::writer(vec![writable(), Reply::BadSequence]);
    let error = peer.write(expected(3)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MalformedData);
    assert_eq!(error.diagnostics().operation, Some(Operation::Write));
    assert_eq!(
        peer.connection.state(),
        crate::ConnectionState::Failed(ErrorKind::MalformedData)
    );
    peer.assert_done();
}
