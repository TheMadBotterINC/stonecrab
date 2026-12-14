//! # Compatibility: docs/parity/opcua.md#OPCUA-CODEC-SERVICE-SUBSET
//!
//! First-party service-body vectors from the pinned model's field order and OPC UA Part 6.
//! Counts, nulls, enum values and little-endian fields are written independently of the
//! generated codec. Every enabled case has a complete body and every truncated prefix.

use crate::codec::{BoundedReader, BoundedWriter, ParseError};
use crate::opcua::codec::{
    Depth, ExpandedNodeId, ExtensionBody, ExtensionObject, Identifier, MAX_STRING_BYTES, NodeId,
    UaByteString, UaString,
};
use crate::opcua::generated::extension_object_definition::ExtensionObjectDefinition;

const NULL: [u8; 4] = [0xFF; 4];
const EMPTY_OBJECT: [u8; 3] = [0, 0, 0];

fn request_header() -> Vec<u8> {
    [
        vec![0, 0],
        vec![0; 8],
        42_u32.to_le_bytes().to_vec(),
        vec![0; 4],
        NULL.to_vec(),
        5000_u32.to_le_bytes().to_vec(),
        EMPTY_OBJECT.to_vec(),
    ]
    .concat()
}
fn response_header() -> Vec<u8> {
    [
        vec![0; 8],
        42_u32.to_le_bytes().to_vec(),
        vec![0; 4],
        vec![0],
        NULL.to_vec(),
        EMPTY_OBJECT.to_vec(),
    ]
    .concat()
}
fn application() -> Vec<u8> {
    [
        NULL.to_vec(),
        NULL.to_vec(),
        vec![0],
        1_u32.to_le_bytes().to_vec(),
        NULL.to_vec(),
        NULL.to_vec(),
        NULL.to_vec(),
    ]
    .concat()
}
fn token() -> Vec<u8> {
    [
        1_u32.to_le_bytes().to_vec(),
        2_u32.to_le_bytes().to_vec(),
        vec![0; 8],
        60_000_u32.to_le_bytes().to_vec(),
    ]
    .concat()
}
fn signature() -> Vec<u8> {
    [NULL, NULL].concat()
}
fn endpoint() -> Vec<u8> {
    [
        NULL.to_vec(),
        application(),
        NULL.to_vec(),
        1_u32.to_le_bytes().to_vec(),
        NULL.to_vec(),
        NULL.to_vec(),
        NULL.to_vec(),
        vec![0],
    ]
    .concat()
}
fn read_value() -> Vec<u8> {
    [
        vec![0, 0],
        13_u32.to_le_bytes().to_vec(),
        NULL.to_vec(),
        vec![0, 0],
        NULL.to_vec(),
    ]
    .concat()
}
fn envelope(id: u16, body: &[u8]) -> Vec<u8> {
    let [low, high] = id.to_le_bytes();
    let type_id = if high == 0 {
        vec![0, low]
    } else {
        vec![1, 0, low, high]
    };
    [
        type_id,
        vec![1],
        i32::try_from(body.len()).unwrap().to_le_bytes().to_vec(),
        body.to_vec(),
    ]
    .concat()
}

// One monitored item in Reporting mode. The request asks for both timestamps and
// the notification supplies both, an explicit Good status and a UInt32 value.
fn subscription_vectors() -> Vec<(&'static str, u16, Vec<u8>)> {
    let word = |n: u32| n.to_le_bytes().to_vec();
    let interval = |millis: f64| millis.to_le_bytes().to_vec();
    let parameters = [
        word(5),
        interval(25.5),
        EMPTY_OBJECT.to_vec(),
        word(8),
        vec![1],
    ]
    .concat();
    let item = [read_value(), word(2), parameters.clone()].concat();
    let result = [
        word(0),
        word(17),
        interval(50.0),
        word(4),
        EMPTY_OBJECT.to_vec(),
    ]
    .concat();
    let create = [request_header(), word(9), word(2), word(1), item.clone()].concat();
    let created = [response_header(), word(1), result.clone(), NULL.to_vec()].concat();
    let subscribe = [
        request_header(),
        interval(25.5),
        word(12_000),
        word(5),
        word(65_536),
        vec![1, 0],
    ]
    .concat();
    let subscribed = [
        response_header(),
        word(9),
        interval(50.0),
        word(12_000),
        word(5),
    ]
    .concat();
    let notification = [
        word(5),
        vec![0x0F, 7],
        word(42),
        word(0),
        10_i64.to_le_bytes().to_vec(),
        11_i64.to_le_bytes().to_vec(),
    ]
    .concat();
    let change = [word(1), notification.clone(), NULL.to_vec()].concat();
    let message = [
        word(3),
        12_i64.to_le_bytes().to_vec(),
        word(1),
        envelope(811, &change),
    ]
    .concat();
    let acknowledgement = [word(9), word(2)].concat();
    let publish = [request_header(), word(1), acknowledgement.clone()].concat();
    let published = [
        response_header(),
        word(9),
        word(1),
        word(3),
        vec![1],
        message.clone(),
        word(1),
        word(0),
        NULL.to_vec(),
    ]
    .concat();
    vec![
        ("MonitoringParameters", 742, parameters),
        ("MonitoredItemCreateRequest", 745, item),
        ("MonitoredItemCreateResult", 748, result),
        ("CreateMonitoredItemsRequest", 751, create),
        ("CreateMonitoredItemsResponse", 754, created),
        ("CreateSubscriptionRequest", 787, subscribe),
        ("CreateSubscriptionResponse", 790, subscribed),
        ("NotificationMessage", 805, message),
        ("MonitoredItemNotification", 808, notification),
        ("DataChangeNotification", 811, change),
        (
            "StatusChangeNotification",
            820,
            [word(0x800A_0000), vec![0x20], word(0x8028_0000)].concat(),
        ),
        ("SubscriptionAcknowledgement", 823, acknowledgement),
        ("PublishRequest", 826, publish),
        ("PublishResponse", 829, published),
        (
            "DeleteSubscriptionsRequest",
            847,
            [request_header(), word(2), word(9), word(17)].concat(),
        ),
        (
            "DeleteSubscriptionsResponse",
            850,
            [
                response_header(),
                word(2),
                word(0),
                word(0x8028_0000),
                NULL.to_vec(),
            ]
            .concat(),
        ),
    ]
}

// Two BaseEventType fields in written order, with NOT(OfType(i=2133)).
// Both events have client handle 5 and carry UInt16 and String variants.
fn event_vectors() -> Vec<(&'static str, u16, Vec<u8>)> {
    let word = |n: u32| n.to_le_bytes().to_vec();
    let text = |name: &str| {
        [
            word(u32::try_from(name.len()).unwrap()),
            name.as_bytes().to_vec(),
        ]
        .concat()
    };
    let clause = |name| {
        [
            vec![1, 0, 0xf9, 7],
            word(1),
            vec![0, 0],
            text(name),
            word(13),
            NULL.to_vec(),
        ]
        .concat()
    };
    let element = word(1);
    let literal = vec![17, 1, 0, 0x55, 8];
    let not = [word(7), word(1), envelope(594, &element)].concat();
    let of_type = [word(14), word(1), envelope(597, &literal)].concat();
    let content = [word(2), not, of_type.clone()].concat();
    let severity = clause("Severity");
    let filter = [
        word(2),
        severity.clone(),
        clause("SourceName"),
        content.clone(),
    ]
    .concat();
    let first = [word(5), word(2), vec![5, 0xf4, 1, 12], text("Pump")].concat();
    let second = [word(5), word(2), vec![5, 1, 0, 12], text("Valve")].concat();
    vec![
        ("ContentFilterElement", 585, of_type),
        ("ContentFilter", 588, content),
        ("ElementOperand", 594, element),
        ("LiteralOperand", 597, literal),
        ("SimpleAttributeOperand", 603, severity),
        ("EventFilter", 727, filter),
        (
            "EventNotificationList",
            916,
            [word(2), first.clone(), second].concat(),
        ),
        ("EventFieldList", 919, first),
    ]
}

// One mandatory Int32 scalar followed by an optional String array of length 3.
fn structure_vectors() -> Vec<(&'static str, u16, Vec<u8>)> {
    let word = |n: i32| n.to_le_bytes().to_vec();
    let count = [
        word(5),
        b"Count".to_vec(),
        vec![0, 0, 6], // absent description, ns=0;i=6
        word(-1),
        NULL.to_vec(),
        word(0),
        vec![0],
    ]
    .concat();
    let labels = [
        word(6),
        b"Labels".to_vec(),
        vec![3], // locale and text present
        word(5),
        b"en-US".to_vec(),
        word(12),
        b"Batch labels".to_vec(),
        vec![0, 12],
        word(1),
        word(1),
        word(3),
        word(64),
        vec![1],
    ]
    .concat();
    let definition = [
        vec![1, 2, 0x89, 0x13], // ns=2;i=5001
        vec![0, 22],            // Structure
        word(1),                // StructureWithOptionalFields
        word(2),
        count,
        labels.clone(),
    ]
    .concat();
    vec![
        ("StructureDefinition", 101, definition),
        ("StructureField", 103, labels),
    ]
}

fn vectors() -> Vec<(&'static str, u16, Vec<u8>)> {
    vec![
        ("ViewDescription", 513, [vec![0, 0], vec![0; 12]].concat()),
        (
            "BrowseDescription",
            516,
            [
                vec![0, 85],
                vec![0; 4],
                vec![0, 33, 1],
                vec![0; 4],
                63_u32.to_le_bytes().to_vec(),
            ]
            .concat(),
        ),
        (
            "ReferenceDescription",
            520,
            [
                vec![0, 33, 1, 0, 85],
                vec![0; 2],
                NULL.to_vec(),
                vec![0],
                1_u32.to_le_bytes().to_vec(),
                vec![0, 0],
            ]
            .concat(),
        ),
        (
            "BrowseResult",
            524,
            [vec![0; 4], NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        (
            "BrowseRequest",
            527,
            [
                request_header(),
                vec![0, 0],
                vec![0; 12],
                65536_u32.to_le_bytes().to_vec(),
                NULL.to_vec(),
            ]
            .concat(),
        ),
        (
            "BrowseResponse",
            530,
            [response_header(), NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        (
            "BrowseNextRequest",
            533,
            [request_header(), vec![1], NULL.to_vec()].concat(),
        ),
        (
            "BrowseNextResponse",
            536,
            [response_header(), NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        (
            "WriteValue",
            670,
            [
                vec![0, 0],
                13_u32.to_le_bytes().to_vec(),
                NULL.to_vec(),
                vec![1, 6, 42, 0, 0, 0],
            ]
            .concat(),
        ),
        (
            "WriteRequest",
            673,
            [request_header(), NULL.to_vec()].concat(),
        ),
        (
            "WriteResponse",
            676,
            [response_header(), NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        ("RequestHeader", 391, request_header()),
        ("ResponseHeader", 394, response_header()),
        ("ServiceFault", 397, response_header()),
        (
            "GetEndpointsRequest",
            428,
            [
                request_header(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
            ]
            .concat(),
        ),
        (
            "GetEndpointsResponse",
            431,
            [response_header(), 1_i32.to_le_bytes().to_vec(), endpoint()].concat(),
        ),
        ("ChannelSecurityToken", 443, token()),
        (
            "OpenSecureChannelRequest",
            446,
            [
                request_header(),
                vec![0; 4],
                vec![0; 4],
                1_u32.to_le_bytes().to_vec(),
                NULL.to_vec(),
                60_000_u32.to_le_bytes().to_vec(),
            ]
            .concat(),
        ),
        (
            "OpenSecureChannelResponse",
            449,
            [response_header(), vec![0; 4], token(), NULL.to_vec()].concat(),
        ),
        ("CloseSecureChannelRequest", 452, request_header()),
        ("ApplicationDescription", 310, application()),
        (
            "UserTokenPolicy",
            306,
            [
                NULL.to_vec(),
                vec![0; 4],
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
            ]
            .concat(),
        ),
        ("EndpointDescription", 314, endpoint()),
        ("SignedSoftwareCertificate", 346, signature()),
        ("SignatureData", 458, signature()),
        (
            "CreateSessionRequest",
            461,
            [
                request_header(),
                application(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                60_000_f64.to_le_bytes().to_vec(),
                vec![0; 4],
            ]
            .concat(),
        ),
        (
            "CreateSessionResponse",
            464,
            [
                response_header(),
                vec![0, 0],
                vec![0, 0],
                60_000_f64.to_le_bytes().to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
                signature(),
                vec![0; 4],
            ]
            .concat(),
        ),
        ("AnonymousIdentityToken", 321, NULL.to_vec()),
        (
            "X509IdentityToken",
            327,
            [NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        (
            "UserNameIdentityToken",
            324,
            [NULL.to_vec(), NULL.to_vec(), NULL.to_vec(), NULL.to_vec()].concat(),
        ),
        (
            "ActivateSessionRequest",
            467,
            [
                request_header(),
                signature(),
                NULL.to_vec(),
                NULL.to_vec(),
                envelope(321, &NULL),
                signature(),
            ]
            .concat(),
        ),
        (
            "ActivateSessionResponse",
            470,
            [
                response_header(),
                NULL.to_vec(),
                NULL.to_vec(),
                NULL.to_vec(),
            ]
            .concat(),
        ),
        (
            "CloseSessionRequest",
            473,
            [request_header(), vec![1]].concat(),
        ),
        ("CloseSessionResponse", 476, response_header()),
        ("ReadValueId", 628, read_value()),
        (
            "ReadRequest",
            631,
            [
                request_header(),
                0_f64.to_le_bytes().to_vec(),
                2_u32.to_le_bytes().to_vec(),
                1_i32.to_le_bytes().to_vec(),
                read_value(),
            ]
            .concat(),
        ),
        (
            "ReadResponse",
            634,
            [
                response_header(),
                1_i32.to_le_bytes().to_vec(),
                vec![1, 6, 42, 0, 0, 0],
                NULL.to_vec(),
            ]
            .concat(),
        ),
    ]
}

fn fixture(name: &str, negative: bool) -> Vec<u8> {
    let suffix = if negative { "-truncated" } else { "" };
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/opcua/services")
        .join(format!("{name}{suffix}.hex"));
    std::fs::read_to_string(path)
        .expect("first-party fixture")
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).expect("hex byte"))
        .collect()
}

fn parse(bytes: &[u8]) -> Result<ExtensionObject, ParseError> {
    let mut reader = BoundedReader::new(bytes);
    let value = ExtensionObject::parse(&mut reader, Depth::new())?;
    reader.expect_eof()?;
    Ok(value)
}
fn encode(value: &ExtensionObject, depth: Depth) -> Result<Vec<u8>, ParseError> {
    let mut writer = BoundedWriter::new(MAX_STRING_BYTES);
    value.serialize(&mut writer, depth)?;
    Ok(writer.into_bytes())
}
fn object(type_id: ExpandedNodeId, body: Vec<u8>) -> ExtensionObject {
    ExtensionObject {
        type_id,
        body: ExtensionBody::Raw(UaByteString::new(body)),
    }
}
fn local(id: u32) -> ExpandedNodeId {
    ExpandedNodeId::local(NodeId::numeric(0, id))
}

// # Compatibility: docs/parity/opcua.md#OPCUA-WIRE-SERVICES-USED
#[test]
fn opcua_the_fourteen_services_round_trip_through_the_codec() {
    use super::service::{decode_response, decode_service, encode_service};
    use ExtensionObjectDefinition as Service;

    // The lane carries a namespace-zero FourByte encoding id followed directly
    // by the service body. The fixtures have no ExtensionObject mask or length.
    fn round_trip(name: &str, id: u16, response: bool) -> Service {
        let [low, high] = id.to_le_bytes();
        let mut wire = vec![1, 0, low, high];
        wire.extend(fixture(name, false));
        let service = decode_service(&wire).unwrap_or_else(|error| panic!("{name}: {error}"));
        if response {
            assert_eq!(decode_response(&wire, 42).unwrap(), service, "{name}");
            assert_eq!(
                decode_response(&wire, 43).unwrap_err().kind(),
                crate::ErrorKind::MalformedData,
                "{name} must reject a foreign request handle"
            );
        }
        let encoded = encode_service(u32::from(id), &service, wire.len()).unwrap();
        assert_eq!(encoded.as_ref(), wire, "{name}");
        assert_eq!(decode_service(&encoded).unwrap(), service);
        assert!(encode_service(u32::from(id), &service, wire.len().saturating_sub(1)).is_err());
        wire.push(0);
        assert!(decode_service(&wire).is_err(), "{name} trailing data");
        service
    }

    macro_rules! exchange {
        ($request:ident = $id:literal $(, $response:ident = $reply:literal)?) => {{
            let Service::$request { request_header, .. } =
                round_trip(stringify!($request), $id, false)
            else {
                panic!("wrong request variant for {}", $id)
            };
            assert_eq!(request_header.request_handle, 42);
            $(
                assert!(matches!(
                    round_trip(stringify!($response), $reply, true),
                    Service::$response { .. }
                ));
            )?
            $id
        }};
    }

    let requests: [u16; 14] = [
        exchange!(GetEndpointsRequest = 428, GetEndpointsResponse = 431),
        exchange!(
            OpenSecureChannelRequest = 446,
            OpenSecureChannelResponse = 449
        ),
        exchange!(CloseSecureChannelRequest = 452), // CLO is one way.
        exchange!(CreateSessionRequest = 461, CreateSessionResponse = 464),
        exchange!(ActivateSessionRequest = 467, ActivateSessionResponse = 470),
        exchange!(CloseSessionRequest = 473, CloseSessionResponse = 476),
        exchange!(BrowseRequest = 527, BrowseResponse = 530),
        exchange!(BrowseNextRequest = 533, BrowseNextResponse = 536),
        exchange!(ReadRequest = 631, ReadResponse = 634),
        exchange!(WriteRequest = 673, WriteResponse = 676),
        exchange!(
            CreateMonitoredItemsRequest = 751,
            CreateMonitoredItemsResponse = 754
        ),
        exchange!(
            CreateSubscriptionRequest = 787,
            CreateSubscriptionResponse = 790
        ),
        exchange!(PublishRequest = 826, PublishResponse = 829),
        exchange!(
            DeleteSubscriptionsRequest = 847,
            DeleteSubscriptionsResponse = 850
        ),
    ];
    assert_eq!(std::collections::BTreeSet::from(requests).len(), 14);
}

#[test]
// covers: OPCUA-WIRE-SERVICES-USED
fn opcua_every_generated_service_has_positive_and_negative_vectors() {
    let mut all = vectors();
    all.extend(subscription_vectors());
    all.extend(event_vectors());
    all.extend(structure_vectors());
    assert_eq!(all.len(), 63, "S119 includes structure metadata");
    for (name, id, body) in all {
        assert_eq!(
            fixture(name, false),
            body,
            "retained independent fixture for {name}"
        );
        assert!(
            ExtensionObjectDefinition::parse(
                &mut BoundedReader::new(&fixture(name, true)),
                Depth::new(),
                i32::from(id)
            )
            .is_err(),
            "retained negative fixture for {name}"
        );
        let mut reader = BoundedReader::new(&body);
        let service = ExtensionObjectDefinition::parse(&mut reader, Depth::new(), i32::from(id))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        reader.expect_eof().unwrap();
        assert!(
            format!("{service:?}").starts_with(name),
            "correct generated case for {id}"
        );
        let mut writer = BoundedWriter::new(body.len());
        service.serialize(&mut writer, Depth::new()).unwrap();
        assert_eq!(
            writer.as_slice(),
            body,
            "independent wire vector for {name}"
        );
        for cut in 0..body.len() {
            let prefix = body.get(..cut).unwrap();
            assert!(
                ExtensionObjectDefinition::parse(
                    &mut BoundedReader::new(prefix),
                    Depth::new(),
                    i32::from(id)
                )
                .is_err(),
                "{name} prefix {cut} must fail"
            );
        }
        assert!(
            service
                .serialize(
                    &mut BoundedWriter::new(body.len().saturating_sub(1)),
                    Depth::new()
                )
                .is_err(),
            "{name} bounded writer"
        );
        let wire = envelope(id, &body);
        let typed = parse(&wire).unwrap();
        assert!(
            matches!(typed.body, ExtensionBody::Known(_)),
            "{name} is decoded"
        );
        assert_eq!(
            typed.length_in_bytes(Depth::new()),
            Ok(wire.len()),
            "{name} measured size"
        );
        assert_eq!(
            encode(&typed, Depth::new()).unwrap(),
            wire,
            "{name} envelope round trip"
        );
    }
}

#[test]
fn opcua_subscription_and_structure_vectors_seed_full_and_truncated_service_bodies() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus/fuzz_opcua_service");
    for (name, id, mut body) in subscription_vectors()
        .into_iter()
        .chain(event_vectors())
        .chain(structure_vectors())
    {
        for suffix in ["", "-truncated"] {
            let seed = std::fs::read(corpus.join(format!("{name}{suffix}"))).expect("fuzz seed");
            let expected = [i32::from(id).to_le_bytes().as_slice(), body.as_slice()].concat();
            assert_eq!(seed, expected, "{name}{suffix}");
            assert_eq!(fixture(name, !suffix.is_empty()), body, "{name}{suffix}");
            body.pop();
        }
    }
}

#[test]
fn opcua_structure_wire_encodings_select_the_mspec_layout_and_keep_the_original_id() {
    for (name, id) in [("StructureDefinition", 122_u16), ("StructureField", 14844)] {
        let body = fixture(name, false);
        let wire = envelope(id, &body);
        let object = parse(&wire).unwrap();
        assert_eq!(object.type_id, local(u32::from(id)));
        assert!(
            matches!(&object.body, ExtensionBody::Known(value) if format!("{value:?}").starts_with(name))
        );
        assert_eq!(encode(&object, Depth::new()).unwrap(), wire);
        assert!(parse(&envelope(id, &fixture(name, true))).is_err());
        let mut custom = object;
        custom.type_id.node_id.namespace = 1;
        let unrecognized = parse(&encode(&custom, Depth::new()).unwrap()).unwrap();
        assert_eq!(
            unrecognized.body,
            ExtensionBody::Raw(UaByteString::new(body))
        );
    }
}

#[test]
fn opcua_structure_definition_decodes_inside_a_data_type_definition_value() {
    use crate::opcua::codec::{DataValue, Scalar, VariantValue};
    use crate::opcua::generated::structure_type::StructureType;

    let body = fixture("StructureDefinition", false);
    let wire = [vec![1, 22], envelope(122, &body)].concat();
    let mut reader = BoundedReader::new(&wire);
    let value = DataValue::parse(&mut reader, Depth::new()).unwrap();
    reader.expect_eof().unwrap();
    let mut writer = BoundedWriter::new(wire.len());
    value.serialize(&mut writer, Depth::new()).unwrap();
    assert_eq!(writer.as_slice(), wire);
    let VariantValue::Scalar(Scalar::ExtensionObject(metadata)) = value.value.unwrap().value else {
        panic!("expected a scalar ExtensionObject");
    };
    assert_eq!(metadata.type_id, local(122));
    let ExtensionBody::Known(definition) = metadata.body else {
        panic!("expected typed structure metadata");
    };
    let ExtensionObjectDefinition::StructureDefinition {
        default_encoding_id,
        base_data_type,
        structure_type,
        fields: Some(fields),
    } = *definition
    else {
        panic!("expected an ordered field list");
    };
    assert_eq!(default_encoding_id, NodeId::numeric(2, 5001));
    assert_eq!(base_data_type, NodeId::numeric(0, 22));
    assert_eq!(
        structure_type,
        StructureType::StructureTypeStructureWithOptionalFields
    );
    let [count, labels] = fields.as_slice() else {
        panic!("expected two fields");
    };
    assert_eq!(count.name, UaString::new("Count"));
    assert_eq!(count.data_type, NodeId::numeric(0, 6));
    assert_eq!(count.value_rank, -1);
    assert_eq!(count.array_dimensions, None);
    assert!(!count.is_optional);
    assert_eq!(labels.name, UaString::new("Labels"));
    assert_eq!(labels.description.locale, Some(UaString::new("en-US")));
    assert_eq!(labels.description.text, Some(UaString::new("Batch labels")));
    assert_eq!(labels.data_type, NodeId::numeric(0, 12));
    assert_eq!(labels.value_rank, 1);
    assert_eq!(labels.array_dimensions.as_deref(), Some([3].as_slice()));
    assert_eq!(labels.max_string_length, 64);
    assert!(labels.is_optional);

    // An encoding in a custom namespace stays raw even when its numeric id
    // and complete payload coincide with a known namespace-zero definition.
    let custom = object(ExpandedNodeId::local(NodeId::numeric(2, 101)), body);
    assert_eq!(
        parse(&encode(&custom, Depth::new()).unwrap()).unwrap(),
        custom
    );
}

#[test]
fn opcua_structure_metadata_counts_are_bounded_by_the_binary_body() {
    let mut prefix = vec![0, 0, 0, 22];
    prefix.extend(0_u32.to_le_bytes());
    let field = [NULL.to_vec(), vec![0, 0, 6], 1_i32.to_le_bytes().to_vec()].concat();
    for (id, header, name) in [(101, prefix, "fields"), (103, field, "arrayDimensions")] {
        let oversized = [header.clone(), 4096_i32.to_le_bytes().to_vec()].concat();
        assert!(matches!(
            parse(&envelope(id, &oversized)),
            Err(ParseError::CountLimit { field, count: 4096, max: 0 }) if field == name
        ));
        let invalid = [header, (-2_i32).to_le_bytes().to_vec()].concat();
        assert!(matches!(
            parse(&envelope(id, &invalid)),
            Err(ParseError::InvalidDiscriminator { field, .. }) if field == name
        ));
    }
}

#[test]
fn opcua_structure_metadata_limits_fields_before_decoding_the_first_one() {
    let max = crate::PlcStruct::MAX_FIELDS;
    let definition = |count: usize| {
        let mut body = vec![0, 0, 0, 22];
        body.extend(0_u32.to_le_bytes());
        body.extend(i32::try_from(count).unwrap().to_le_bytes());
        for i in 0..count {
            let name = format!("Field{i}");
            body.extend(i32::try_from(name.len()).unwrap().to_le_bytes());
            body.extend(name.as_bytes());
            body.extend([0, 0, 6]); // No description, Int32.
            body.extend(NULL); // Scalar rank.
            body.extend(NULL); // No dimensions.
            body.extend([0; 5]); // No string limit, mandatory.
        }
        body
    };
    let at_limit = definition(max);
    let over_limit = definition(max + 1);
    let expected = ParseError::CountLimit {
        field: "fields",
        count: max + 1,
        max,
    };
    // Even a complete body must fail immediately after the field count.
    let mut reader = BoundedReader::new(&over_limit);
    assert_eq!(
        ExtensionObjectDefinition::parse(&mut reader, Depth::new(), 101),
        Err(expected.clone())
    );
    assert_eq!(reader.remaining(), over_limit.len() - 12);
    for id in [101, 122] {
        assert_eq!(parse(&envelope(id, &over_limit)), Err(expected.clone()));
        let wire = envelope(id, &at_limit);
        let parsed = parse(&wire).unwrap();
        assert_eq!(encode(&parsed, Depth::new()).unwrap(), wire);
    }
}

#[test]
fn opcua_structure_types_and_null_or_empty_fields_are_preserved() {
    for kind in 0..=4_u32 {
        for count in [-1_i32, 0] {
            let body = [
                vec![0, 0, 0, 22],
                kind.to_le_bytes().to_vec(),
                count.to_le_bytes().to_vec(),
            ]
            .concat();
            let wire = envelope(101, &body);
            let parsed = parse(&wire).unwrap();
            assert_eq!(encode(&parsed, Depth::new()).unwrap(), wire);
            let ExtensionBody::Known(metadata) = parsed.body else {
                panic!("expected known structure metadata");
            };
            let ExtensionObjectDefinition::StructureDefinition {
                structure_type,
                fields,
                ..
            } = *metadata
            else {
                panic!("expected StructureDefinition");
            };
            assert_eq!(structure_type.value(), kind);
            assert_eq!(fields, (count == 0).then(Vec::new));
        }
    }
    let invalid = [
        vec![0, 0, 0, 22],
        5_u32.to_le_bytes().to_vec(),
        NULL.to_vec(),
    ]
    .concat();
    assert!(matches!(
        parse(&envelope(101, &invalid)),
        Err(ParseError::InvalidDiscriminator {
            field: "StructureType",
            value: 5
        })
    ));
}

#[test]
fn opcua_event_arrays_preserve_null_empty_and_null_variant_fields() {
    use crate::opcua::codec::Variant;
    for (count, expected, bytes) in [
        (-1_i32, None, vec![]),
        (0, Some(vec![]), vec![]),
        (1, Some(vec![Variant::default()]), vec![0]),
    ] {
        let data = [
            5_u32.to_le_bytes().to_vec(),
            count.to_le_bytes().to_vec(),
            bytes,
        ]
        .concat();
        let wire = envelope(919, &data);
        let parsed = parse(&wire).unwrap();
        assert_eq!(encode(&parsed, Depth::new()).unwrap(), wire);
        assert_eq!(
            parsed.body,
            ExtensionBody::Known(Box::new(ExtensionObjectDefinition::EventFieldList {
                client_handle: 5,
                event_fields: expected,
            }))
        );
    }
}

#[test]
fn opcua_malformed_event_filters_and_notifications_cannot_fall_back_to_raw_bodies() {
    let word = |n: i32| n.to_le_bytes().to_vec();
    for (id, prefix, expected) in [
        (727, vec![], "selectClauses"),
        (727, word(0), "elements"),
        (727, [word(1), vec![0, 0]].concat(), "browsePath"),
        (588, [word(1), word(7)].concat(), "filterOperands"),
        (916, vec![], "events"),
        (916, [word(1), word(5)].concat(), "eventFields"),
    ] {
        let body = [prefix, word(i32::MAX)].concat();
        assert!(
            matches!(
                parse(&envelope(id, &body)),
                Err(ParseError::CountLimit { field, .. }) if field == expected
            ),
            "{expected}"
        );
    }

    let invalid_operator = [word(0), word(1), word(18), word(0)].concat();
    assert!(matches!(
        parse(&envelope(727, &invalid_operator)),
        Err(ParseError::InvalidDiscriminator {
            field: "FilterOperator",
            value: 18
        })
    ));
    let bad_variant = [word(1), word(5), word(1), vec![26]].concat();
    let message = [vec![0; 12], word(1), envelope(916, &bad_variant)].concat();
    assert!(matches!(
        parse(&envelope(805, &message)),
        Err(ParseError::InvalidDiscriminator {
            field: "VariantType",
            value: 26
        })
    ));
}

#[test]
fn opcua_status_change_is_decoded_inside_a_notification_message() {
    let message = |truncated| {
        let body = fixture("StatusChangeNotification", truncated);
        let message = [
            7_u32.to_le_bytes().to_vec(),
            vec![0; 8],
            1_i32.to_le_bytes().to_vec(),
            envelope(820, &body),
        ]
        .concat();
        parse(&envelope(805, &message))
    };
    let ExtensionBody::Known(message_body) = message(false).unwrap().body else {
        panic!("expected a decoded notification message");
    };
    let ExtensionObjectDefinition::NotificationMessage {
        sequence_number: 7,
        notification_data: Some(objects),
        ..
    } = *message_body
    else {
        panic!("expected sequence 7");
    };
    let [
        ExtensionObject {
            body: ExtensionBody::Known(notification),
            ..
        },
    ] = objects.as_slice()
    else {
        panic!("expected one decoded notification");
    };
    let ExtensionObjectDefinition::StatusChangeNotification {
        status,
        diagnostic_info,
    } = notification.as_ref()
    else {
        panic!("expected a status change");
    };
    assert_eq!(status.0, 0x800A_0000);
    assert_eq!(diagnostic_info.inner_status.unwrap().0, 0x8028_0000);
    assert!(matches!(message(true), Err(ParseError::Truncated { .. })));
}

#[test]
fn opcua_delete_subscriptions_preserves_result_order_and_bounds_the_id_count() {
    let request = parse(&envelope(
        847,
        &fixture("DeleteSubscriptionsRequest", false),
    ))
    .unwrap();
    let ExtensionBody::Known(request) = request.body else {
        panic!("expected a decoded deletion request");
    };
    let ExtensionObjectDefinition::DeleteSubscriptionsRequest {
        subscription_ids, ..
    } = *request
    else {
        panic!("expected DeleteSubscriptionsRequest");
    };
    assert_eq!(subscription_ids, Some(vec![9, 17]));
    let response = parse(&envelope(
        850,
        &fixture("DeleteSubscriptionsResponse", false),
    ))
    .unwrap();
    let ExtensionBody::Known(response) = response.body else {
        panic!("expected a decoded deletion response");
    };
    let ExtensionObjectDefinition::DeleteSubscriptionsResponse {
        results: Some(results),
        diagnostic_infos,
        ..
    } = *response
    else {
        panic!("expected DeleteSubscriptionsResponse with results");
    };
    assert_eq!(
        results.iter().map(|result| result.0).collect::<Vec<_>>(),
        [0, 0x8028_0000]
    );
    assert_eq!(diagnostic_infos, None);
    let oversized = [request_header(), i32::MAX.to_le_bytes().to_vec()].concat();
    assert!(matches!(
        parse(&envelope(847, &oversized)),
        Err(ParseError::CountLimit {
            field: "subscriptionIds",
            ..
        })
    ));
}

#[test]
fn opcua_subscription_bodies_reject_unknown_modes_and_malformed_nested_counts() {
    let unknown_mode = [
        read_value(),
        3_u32.to_le_bytes().to_vec(),
        fixture("MonitoringParameters", false),
    ]
    .concat();
    assert!(matches!(
        parse(&envelope(745, &unknown_mode)),
        Err(ParseError::InvalidDiscriminator {
            field: "MonitoringMode",
            value: 3
        })
    ));
    let oversized = [vec![0; 12], i32::MAX.to_le_bytes().to_vec()].concat();
    assert!(matches!(
        parse(&envelope(805, &oversized)),
        Err(ParseError::CountLimit {
            field: "notificationData",
            ..
        })
    ));
    let malformed = [
        vec![0; 12],
        1_i32.to_le_bytes().to_vec(),
        envelope(811, &(-2_i32).to_le_bytes()),
    ]
    .concat();
    assert!(
        matches!(
            parse(&envelope(805, &malformed)),
            Err(ParseError::InvalidDiscriminator {
                field: "monitoredItems",
                ..
            })
        ),
        "a malformed known data change cannot fall back to raw bytes"
    );
}

#[test]
fn opcua_disabled_and_unknown_bodies_remain_raw_and_preserve_identity() {
    for id in [0_u32, 940, 100_000, u32::MAX] {
        let raw = object(local(id), vec![0xAA, 0xBB]);
        let wire = encode(&raw, Depth::new()).unwrap();
        assert_eq!(parse(&wire).unwrap(), raw, "unsupported id {id} survives");
    }
    let id = NodeId::numeric(0, 391);
    for type_id in [
        ExpandedNodeId::local(NodeId::numeric(2, 391)),
        ExpandedNodeId {
            node_id: id.clone(),
            namespace_uri: Some(UaString::new("urn:custom")),
            server_index: None,
        },
        ExpandedNodeId {
            node_id: id,
            namespace_uri: None,
            server_index: Some(2),
        },
        ExpandedNodeId::local(NodeId {
            namespace: 0,
            identifier: Identifier::String(UaString::new("391")),
        }),
    ] {
        let raw = object(type_id, vec![0xFF]);
        assert_eq!(
            parse(&encode(&raw, Depth::new()).unwrap()).unwrap(),
            raw,
            "custom identity never uses the namespace-zero table"
        );
    }
    for bytes in [UaByteString::null(), UaByteString::new(Vec::new())] {
        let raw = ExtensionObject {
            type_id: local(940),
            body: ExtensionBody::Raw(bytes),
        };
        assert_eq!(
            parse(&encode(&raw, Depth::new()).unwrap()).unwrap(),
            raw,
            "disabled body retains null/empty distinction"
        );
    }
}

#[test]
fn opcua_recognized_malformed_bodies_never_fall_back_to_raw() {
    assert!(
        matches!(
            parse(&envelope(391, &[])),
            Err(ParseError::Truncated { .. })
        ),
        "known empty body is malformed"
    );
    let mut trailing = request_header();
    trailing.push(0xAA);
    assert_eq!(
        parse(&envelope(391, &trailing)),
        Err(ParseError::TrailingBytes { remaining: 1 })
    );
    // ApplicationType 99 is an invalid enum inside a recognized ApplicationDescription.
    let invalid = [
        NULL.to_vec(),
        NULL.to_vec(),
        vec![0],
        99_u32.to_le_bytes().to_vec(),
    ]
    .concat();
    assert!(
        matches!(
            parse(&envelope(310, &invalid)),
            Err(ParseError::InvalidDiscriminator {
                field: "ApplicationType",
                ..
            })
        ),
        "an inner discriminator error is not an unknown body"
    );
    let enormous = [
        request_header(),
        vec![0; 8],
        vec![2, 0, 0, 0],
        i32::MAX.to_le_bytes().to_vec(),
    ]
    .concat();
    assert!(
        matches!(
            parse(&envelope(631, &enormous)),
            Err(ParseError::CountLimit { .. })
        ),
        "declared count is bounded before allocation"
    );
}

#[test]
fn opcua_known_body_recursion_uses_one_shared_budget() {
    let prefix = request_header();
    let prefix = prefix
        .get(..prefix.len().saturating_sub(EMPTY_OBJECT.len()))
        .unwrap();
    let mut body = request_header();
    for _ in 0..Depth::LIMIT {
        body = [prefix.to_vec(), envelope(391, &body)].concat();
    }
    assert!(
        matches!(
            parse(&envelope(391, &body)),
            Err(ParseError::RecursionLimit { .. })
        ),
        "generated-to-external recursion stays bounded"
    );
    let known = parse(&envelope(391, &request_header())).unwrap();
    let mut depth = Depth::new();
    for _ in 1..Depth::LIMIT {
        depth = depth.enter().unwrap();
    }
    assert!(
        matches!(
            known.length_in_bytes(depth),
            Err(ParseError::RecursionLimit { .. })
        ),
        "length shares the budget"
    );
    assert!(
        matches!(
            encode(&known, depth),
            Err(ParseError::RecursionLimit { .. })
        ),
        "encode shares the budget"
    );
}

#[test]
fn opcua_known_body_cannot_exceed_the_binary_body_budget() {
    let large = ExtensionObject {
        type_id: local(321),
        body: ExtensionBody::Known(Box::new(
            ExtensionObjectDefinition::AnonymousIdentityToken {
                policy_id: UaString::new("x".repeat(MAX_STRING_BYTES)),
            },
        )),
    };
    assert!(
        matches!(
            large.length_in_bytes(Depth::new()),
            Err(ParseError::OversizedLength { .. })
        ),
        "length must fit the bounded encoded body"
    );
    assert!(
        matches!(
            encode(&large, Depth::new()),
            Err(ParseError::OversizedLength { .. })
        ),
        "write uses the same body budget"
    );
}

#[test]
fn opcua_generated_external_recursion_fits_a_two_mib_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let prefix = request_header();
            let prefix = prefix
                .get(..prefix.len().saturating_sub(EMPTY_OBJECT.len()))
                .unwrap();
            let mut body = request_header();
            for _ in 2..Depth::LIMIT {
                body = [prefix.to_vec(), envelope(391, &body)].concat();
            }
            let wire = envelope(391, &body);
            let parsed = parse(&wire).expect("the complete shared recursion budget fits");
            assert_eq!(
                encode(&parsed, Depth::new()).unwrap(),
                wire,
                "deep known bodies round trip"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
