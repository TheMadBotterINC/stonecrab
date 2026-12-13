use std::sync::Arc;

use super::*;
use crate::codec::{BoundedReader, BoundedWriter};
use crate::opcua::OpcuaAddress;
use crate::opcua::codec::{
    Array, Depth, LocalizedText, Scalar, StatusCode, UaByteString, VariantValue,
};
use crate::{ByteOrder, QueuePolicy, ResourceLimits, SubscriptionKind, Tag};

fn request(tags: &[(&str, &[&str])]) -> SubscribeRequest {
    let mut builder = SubscribeRequest::builder(
        ResourceLimits::builder().build().unwrap(),
        SubscriptionKind::Event,
        QueuePolicy::Backpressure,
    );
    for (index, &(address, names)) in tags.iter().enumerate() {
        let tag = Tag::new(
            TagId::new(&format!("source{index}")).unwrap(),
            Arc::new(OpcuaAddress::parse(address).unwrap()),
        );
        let mut options = SubscribeOptions::default();
        for name in names {
            options = options.with_event_field(name).unwrap();
        }
        builder = builder.tag_with_options(tag, options);
    }
    builder.build().unwrap()
}

#[test]
fn opcua_event_selection_preserves_both_tag_order_and_field_order() {
    let request = request(&[
        ("ns=0;i=2253|Time=1,EventId=1", &[]),
        ("ns=0;i=2253", &["Message", "µ"]),
        ("ns=0;i=2253|Time=2,Severity=1", &["Time", "Severity"]),
    ]);
    // A matching declaration in both sources consumes its UTF-8 bytes just once.
    let names = fields(&request, 32).unwrap();
    assert_eq!(
        names,
        [
            vec!["Time", "EventId"],
            vec!["Message", "µ"],
            vec!["Time", "Severity"],
        ]
    );
    assert_eq!(
        fields(&request, 31).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
}

#[test]
fn opcua_event_selection_refuses_empty_or_conflicting_declarations() {
    for request in [
        request(&[("ns=0;i=2253", &["Time"]), ("ns=0;i=2253", &[])]),
        request(&[("ns=0;i=2253|Time=1,EventId=1", &["EventId", "Time"])]),
        request(&[("ns=0;i=2253|Time=1", &["time"])]),
    ] {
        assert_eq!(
            fields(&request, 100).unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
    }
}

#[cfg(feature = "sim")]
#[test]
fn opcua_explicit_event_fields_cannot_override_a_foreign_address() {
    let tag = Tag::new(
        TagId::new("source").unwrap(),
        Arc::new(crate::sim::SimAddress::parse("STATE/boiler temp:f32").unwrap()),
    );
    let options = SubscribeOptions::default()
        .with_event_field("Time")
        .unwrap();
    let request = SubscribeRequest::builder(
        ResourceLimits::builder().build().unwrap(),
        SubscriptionKind::Event,
        QueuePolicy::Backpressure,
    )
    .tag_with_options(tag, options)
    .build()
    .unwrap();
    assert_eq!(
        fields(&request, 100).unwrap_err().kind(),
        ErrorKind::InvalidAddress
    );
}

#[test]
fn opcua_event_address_fields_obey_name_and_structure_limits() {
    let longest = "x".repeat(TagId::MAX_BYTES);
    let at_limit = format!("ns=0;i=2253|{longest}=1");
    assert_eq!(
        fields(&request(&[(&at_limit, &[])]), 0).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(
        fields(&request(&[(&at_limit, &[])]), TagId::MAX_BYTES).unwrap(),
        [vec![longest.clone()]]
    );
    let too_long = format!("ns=0;i=2253|{longest}x=1");
    let keys = ('a'..='z')
        .flat_map(|first| {
            ('a'..='z')
                .chain('A'..='Z')
                .map(move |last| format!("{first}{last}=1"))
        })
        .take(PlcStruct::MAX_FIELDS)
        .collect::<Vec<_>>()
        .join(",");
    let full = format!("ns=0;i=2253|{keys}");
    let selection = fields(&request(&[(&full, &[])]), usize::MAX).unwrap();
    assert_eq!(selection.first().unwrap().len(), PlcStruct::MAX_FIELDS);
    for address in [too_long, format!("{full},Extra=1")] {
        assert_eq!(
            fields(&request(&[(&address, &[])]), usize::MAX)
                .unwrap_err()
                .kind(),
            ErrorKind::ResourceLimit
        );
    }
}

#[test]
fn opcua_event_filter_selects_base_event_values_in_namespace_zero() {
    let names = ["Time".to_owned(), "EventId".to_owned()];
    let filter = filter(&names);
    let depth = Depth::new();
    let mut writer = BoundedWriter::new(filter.length_in_bytes(depth).unwrap());
    filter.serialize(&mut writer, depth).unwrap();
    let wire = writer.into_bytes();
    let mut reader = BoundedReader::new(&wire);
    assert_eq!(ExtensionObject::parse(&mut reader, depth).unwrap(), filter);
    reader.expect_eof().unwrap();

    // Inspect each operand on the wire independently of the generated EventFilter parser.
    let mut reader = BoundedReader::new(&wire);
    let le = ByteOrder::LittleEndian;
    assert_eq!(
        ExpandedNodeId::parse(&mut reader, depth).unwrap(),
        ExpandedNodeId::local(NodeId::numeric(0, 727))
    );
    assert_eq!(reader.read_u8().unwrap(), 1, "binary encoding");
    let size = reader.read_i32(le).unwrap();
    assert_eq!(usize::try_from(size).unwrap(), reader.remaining());
    assert_eq!(reader.read_i32(le).unwrap(), 2, "select clauses");
    for name in names {
        assert_eq!(
            NodeId::parse(&mut reader, depth).unwrap(),
            NodeId::numeric(0, 2041)
        );
        assert_eq!(reader.read_i32(le).unwrap(), 1, "one path component");
        assert_eq!(reader.read_u16(le).unwrap(), 0, "standard namespace");
        assert_eq!(
            UaString::parse(&mut reader, depth).unwrap(),
            UaString::new(name)
        );
        assert_eq!(reader.read_u32(le).unwrap(), 13, "Value attribute");
        assert_eq!(
            UaString::parse(&mut reader, depth).unwrap(),
            UaString::null()
        );
    }
    assert_eq!(reader.read_i32(le).unwrap(), 0, "no where clauses");
    reader.expect_eof().unwrap();
}

#[test]
fn opcua_event_fields_are_mapped_by_position_against_the_tag_config_keys() {
    let request = request(&[(
        "ns=0;i=2253|Severity=1,EventId=1,Message=1,Status=1,Time=1",
        &[],
    )]);
    let names = fields(&request, 100).unwrap().pop().unwrap();
    let id = TagId::new("source0").unwrap();
    let now = Instant::now();
    let message = LocalizedText {
        text: Some(UaString::new("running")),
        locale: Some(UaString::new("en")),
    };
    let values = vec![
        Variant::scalar(Scalar::UInt16(10)),
        Variant::scalar(Scalar::ByteString(UaByteString::new(vec![1, 2, 3]))),
        Variant::scalar(Scalar::LocalizedText(message)),
        Variant::scalar(Scalar::StatusCode(StatusCode(0x800A_0000))),
        Variant::default(),
    ];
    let mut budget = 8;
    let event = item(id.clone(), &names, values, now, &mut budget);
    assert_eq!(event.tag(), &id);
    assert_eq!(event.sampled_at(), now);
    assert_eq!(event.status(), None);
    assert_eq!((event.source_time(), event.server_time()), (None, None));
    let text = PlcStruct::new(vec![
        ("text".to_owned(), PlcValue::String("running".to_owned())),
        ("locale".to_owned(), PlcValue::String("en".to_owned())),
    ])
    .unwrap();
    let expected = PlcStruct::new(vec![
        ("Severity".to_owned(), PlcValue::U16(10)),
        ("EventId".to_owned(), PlcValue::Bytes(vec![1, 2, 3])),
        ("Message".to_owned(), PlcValue::Struct(text)),
        (
            "Status".to_owned(),
            PlcValue::String("BadTimeout (0x800A0000)".to_owned()),
        ),
        ("Time".to_owned(), PlcValue::Null),
    ])
    .unwrap();
    assert_eq!(
        event.outcome().as_ref().unwrap(),
        &PlcValue::Struct(expected)
    );
    assert_eq!(budget, 0);
}

#[test]
fn opcua_empty_event_without_any_selected_fields_is_not_a_valid_structure() {
    let mut budget = 1;
    let event = item(
        TagId::new("empty").unwrap(),
        &[],
        Vec::new(),
        Instant::now(),
        &mut budget,
    );
    assert_eq!(
        event.outcome().as_ref().unwrap_err().kind(),
        ErrorKind::MalformedData
    );
    assert_eq!(budget, 1);
}

#[test]
fn opcua_event_missing_extra_or_undecodable_fields_fail_only_the_item() {
    let mut budget = 20;
    let tag = TagId::new("alarm").unwrap();
    let names = ["Message".to_owned()];
    for (values, kind) in [
        (vec![], ErrorKind::MalformedData),
        (vec![Variant::default(); 2], ErrorKind::MalformedData),
        (
            vec![Variant::scalar(Scalar::String(UaString::from_bytes(vec![
                0xff,
            ])))],
            ErrorKind::MalformedData,
        ),
        (
            vec![Variant::scalar(Scalar::ExpandedNodeId(
                ExpandedNodeId::local(NodeId::numeric(0, 1)),
            ))],
            ErrorKind::Unsupported(Operation::Subscribe),
        ),
    ] {
        let event = item(tag.clone(), &names, values, Instant::now(), &mut budget);
        let error = event.outcome().as_ref().unwrap_err();
        assert_eq!(error.kind(), kind);
        assert_eq!(
            error.error().diagnostics().operation,
            Some(Operation::Subscribe)
        );
        assert_eq!(
            error.error().diagnostics().category,
            Some(FailureCategory::Protocol)
        );
        assert_eq!(event.tag(), &tag);
        assert_eq!(event.status(), None);
    }
    let next = item(
        tag,
        &names,
        vec![Variant::default()],
        Instant::now(),
        &mut budget,
    );
    assert!(next.outcome().is_ok());
}

#[test]
fn opcua_event_fields_are_mapped_by_position() {
    let now = Instant::now();
    let id = TagId::new("event").unwrap();
    let names = ["Z".to_owned(), "A".to_owned()];
    let mut budget = 5;
    let values = vec![
        Variant {
            value: VariantValue::Array(Array::Int32(Some(vec![10, 20]))),
            dimensions: None,
        },
        Variant::scalar(Scalar::Boolean(true)),
    ];
    let event = item(id.clone(), &names, values.clone(), now, &mut budget);
    let expected = PlcStruct::new(vec![
        (
            "Z".to_owned(),
            PlcValue::List(vec![PlcValue::I32(10), PlcValue::I32(20)]),
        ),
        ("A".to_owned(), PlcValue::Bool(true)),
    ])
    .unwrap();
    assert_eq!(
        event.outcome().as_ref().unwrap(),
        &PlcValue::Struct(expected)
    );
    assert_eq!(budget, 0);
    for mut left in [budget, 2, 4] {
        let event = item(id.clone(), &names, values.clone(), now, &mut left);
        assert_eq!(
            event.outcome().as_ref().unwrap_err().kind(),
            ErrorKind::ResourceLimit
        );
    }
    let large = vec!["name".to_owned(); PlcStruct::MAX_FIELDS + 1];
    let values = vec![Variant::default(); large.len()];
    let mut budget = value::MAX_VALUE_NODES;
    let event = item(id, &large, values, now, &mut budget);
    assert_eq!(
        event.outcome().as_ref().unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(budget, value::MAX_VALUE_NODES);
}
