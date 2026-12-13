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
