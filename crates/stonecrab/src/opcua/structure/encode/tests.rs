use super::*;
use crate::opcua::codec::{LocalizedText, NodeId, UaString};

fn field(name: &str, kind: u32) -> StructureField {
    StructureField {
        name: UaString::new(name),
        description: LocalizedText::default(),
        data_type: NodeId::numeric(0, kind),
        value_rank: -1,
        array_dimensions: None,
        max_string_length: 0,
        is_optional: false,
    }
}

fn list(name: &str, kind: u32) -> StructureField {
    StructureField {
        value_rank: 1,
        ..field(name, kind)
    }
}

fn optional(name: &str, kind: u32) -> StructureField {
    StructureField {
        is_optional: true,
        ..field(name, kind)
    }
}

fn input<const N: usize>(entries: [(&str, PlcValue); N]) -> PlcStruct {
    PlcStruct::new(
        entries
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
    .unwrap()
}

fn limited(bytes: usize, nodes: usize) -> Budget {
    let mut budget = Budget::new(bytes);
    budget
        .charge_nodes(PlcStruct::MAX_NODES.checked_sub(nodes).unwrap())
        .unwrap();
    budget
}

fn wire(fields: &[StructureField], masked: bool, value: &PlcStruct, expected: &[u8], nodes: usize) {
    let mut budget = limited(expected.len(), nodes);
    let actual = encode(fields, masked, value, &mut budget).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(budget.remaining_bytes(), 0);
    assert_eq!(
        budget.charge_nodes(1).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
}

fn rejected(fields: &[StructureField], masked: bool, value: &PlcStruct, kind: ErrorKind) -> String {
    let mut budget = Budget::new(128);
    let error = encode(fields, masked, value, &mut budget).unwrap_err();
    assert_eq!(error.kind(), kind);
    assert_eq!(budget.remaining_bytes(), 128);
    budget.charge_nodes(PlcStruct::MAX_NODES).unwrap();
    error.to_string()
}

#[test]
fn scalar_and_array_bodies_follow_the_layout_not_the_input_order() {
    let cases = [
        (1, PlcValue::Bool(true), vec![1]),
        (2, PlcValue::I8(-2), vec![254]),
        (3, PlcValue::U8(255), vec![255]),
        (4, PlcValue::I16(-123), (-123_i16).to_le_bytes().to_vec()),
        (5, PlcValue::U16(1234), 1234_u16.to_le_bytes().to_vec()),
        (6, PlcValue::I32(i32::MIN), i32::MIN.to_le_bytes().to_vec()),
        (7, PlcValue::U32(u32::MAX), u32::MAX.to_le_bytes().to_vec()),
        (8, PlcValue::I64(i64::MIN), i64::MIN.to_le_bytes().to_vec()),
        (9, PlcValue::U64(u64::MAX), u64::MAX.to_le_bytes().to_vec()),
        (10, PlcValue::F32(-1.5), (-1.5_f32).to_le_bytes().to_vec()),
        (11, PlcValue::F64(2.5), 2.5_f64.to_le_bytes().to_vec()),
        (
            12,
            PlcValue::String("µ".to_owned()),
            vec![2, 0, 0, 0, 194, 181],
        ),
    ];
    let mut fields = Vec::new();
    let mut supplied = Vec::new();
    let mut body = Vec::new();
    for (kind, value, bytes) in cases {
        let name = format!("member{kind}");
        fields.push(field(&name, kind));
        supplied.push((name, value.clone()));
        body.extend(&bytes);
        let mut array = list("a", kind);
        array.array_dimensions = Some(vec![1]);
        let elements = input([("a", PlcValue::List(vec![value]))]);
        let mut wire_array = 1_i32.to_le_bytes().to_vec();
        wire_array.extend(bytes);
        wire(&[array], false, &elements, &wire_array, 3);
    }
    let ordered = PlcStruct::new(supplied.clone()).unwrap();
    supplied.reverse();
    wire(
        &fields,
        false,
        &PlcStruct::new(supplied).unwrap(),
        &body,
        13,
    );
    let mut budget = 13;
    assert_eq!(
        decode::decode(&fields, false, &body, &mut budget).unwrap(),
        PlcValue::Struct(ordered)
    );
    assert_eq!(budget, 0);
}

#[test]
fn mask_counts_only_optional_declarations_and_distinguishes_omitted_null_and_empty() {
    let fields = [
        optional("absent", 6),
        field("count", 3),
        optional("null", 12),
        list("empty", 12),
        optional("text", 12),
        StructureField {
            is_optional: true,
            ..list("null_array", 3)
        },
        list("strings", 12),
    ];
    let value = input([
        ("text", PlcValue::String(String::new())),
        ("null", PlcValue::Null),
        ("count", PlcValue::I32(42)),
        ("empty", PlcValue::List(vec![])),
        ("null_array", PlcValue::Null),
        (
            "strings",
            PlcValue::List(vec![PlcValue::Null, PlcValue::Char('é')]),
        ),
    ]);
    let mut body = vec![14, 0, 0, 0, 42];
    for length in [-1_i32, 0, 0, -1, 2, -1, 2] {
        body.extend(length.to_le_bytes());
    }
    body.extend("é".as_bytes());
    wire(&fields, true, &value, &body, 9);
    wire(&[], false, &input([]), &[], 1);
    wire(&[], true, &input([]), &[0; 4], 1);
    let optional_fields: Vec<_> = (0..32).map(|i| optional(&format!("n{i}"), 3)).collect();
    wire(
        &optional_fields,
        true,
        &input([("n31", PlcValue::U8(1))]),
        &[0, 0, 0, 128, 1],
        2,
    );
}

#[test]
fn names_are_deterministic_escaped_and_bounded_without_echoing_values() {
    let layout = [field("first", 3), field("last", 3)];
    let missing = rejected(&layout, false, &input([]), ErrorKind::InvalidDataType);
    assert!(missing.contains("missing required field \"first\""));
    let unknown = input([
        ("Z\n", PlcValue::String("secret".to_owned())),
        ("A", PlcValue::Null),
    ]);
    let message = rejected(&[], false, &unknown, ErrorKind::InvalidDataType);
    assert!(message.contains(r#"unknown field "Z\n""#));
    assert!(!message.contains("secret"));
    let name = format!("{}µsuffix", "n".repeat(TagId::MAX_BYTES - 1));
    let long = input([(&name, PlcValue::Null)]);
    let message = rejected(&[], false, &long, ErrorKind::InvalidDataType);
    assert!(message.ends_with(&format!("{}\"", "n".repeat(TagId::MAX_BYTES - 1))));
}

#[test]
fn invalid_layouts_and_unsupported_types_fail_even_when_omitted() {
    let empty = input([]);
    let invalid = ErrorKind::MalformedData;
    rejected(&[optional("x", 3)], false, &empty, invalid);
    rejected(&[optional("x", 3), optional("x", 6)], true, &empty, invalid);
    rejected(&[optional(" x", 3)], true, &empty, invalid);
    let bad_shape = StructureField {
        array_dimensions: Some(vec![1]),
        ..optional("x", 3)
    };
    rejected(&[bad_shape], true, &empty, invalid);
    let unsupported = ErrorKind::Unsupported(Operation::Write);
    rejected(&[optional("x", 22)], true, &empty, unsupported);
    let nested = StructureField {
        data_type: NodeId::numeric(2, 6),
        ..optional("x", 6)
    };
    rejected(&[nested], true, &empty, unsupported);
    let matrix = StructureField {
        value_rank: 2,
        ..optional("x", 6)
    };
    rejected(&[matrix], true, &empty, unsupported);
    rejected(
        &vec![optional("x", 3); 33],
        true,
        &empty,
        ErrorKind::ResourceLimit,
    );
    rejected(
        &vec![field("x", 3); PlcStruct::MAX_FIELDS + 1],
        false,
        &empty,
        ErrorKind::ResourceLimit,
    );
}

#[test]
fn values_must_fit_the_wire_type_rank_and_declared_bounds_exactly() {
    let invalid = ErrorKind::InvalidDataType;
    for (kind, value) in [
        (1, PlcValue::U8(1)),
        (2, PlcValue::I64(128)),
        (3, PlcValue::I8(-1)),
        (6, PlcValue::Null),
        (9, PlcValue::F64(1.0)),
        (10, PlcValue::F64(0.1)),
        (11, PlcValue::I16(3)),
        (12, PlcValue::Bytes(vec![])),
        (12, PlcValue::List(vec![])),
    ] {
        rejected(&[field("x", kind)], false, &input([("x", value)]), invalid);
    }
    for value in [
        PlcValue::U8(1),
        PlcValue::List(vec![PlcValue::Null]),
        PlcValue::List(vec![PlcValue::List(vec![])]),
    ] {
        rejected(&[list("x", 3)], false, &input([("x", value)]), invalid);
    }
    let mut labels = list("x", 12);
    let strings = input([(
        "x",
        PlcValue::List(vec![PlcValue::Null, PlcValue::Char('µ')]),
    )]);
    labels.array_dimensions = Some(vec![1]);
    rejected(std::slice::from_ref(&labels), false, &strings, invalid);
    labels.array_dimensions = Some(vec![0]);
    labels.max_string_length = 1;
    rejected(std::slice::from_ref(&labels), false, &strings, invalid);
    labels.max_string_length = 2;
    wire(
        &[labels],
        false,
        &strings,
        &[2, 0, 0, 0, 255, 255, 255, 255, 2, 0, 0, 0, 194, 181],
        4,
    );
}

#[test]
fn budget_charges_only_complete_bodies_including_counts_and_array_elements() {
    let layout = [field("n", 3), list("a", 3)];
    let value = input([
        ("n", PlcValue::U8(7)),
        ("a", PlcValue::List(vec![PlcValue::U8(8)])),
    ]);
    for (bytes, nodes) in [(0, 4), (5, 4), (9, 4), (10, 2), (10, 3)] {
        let mut budget = limited(bytes, nodes);
        let error = encode(&layout, true, &value, &mut budget).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ResourceLimit);
        assert_eq!(budget.remaining_bytes(), bytes);
        budget.charge_nodes(nodes).unwrap();
    }
    wire(&layout, true, &value, &[0, 0, 0, 0, 7, 1, 0, 0, 0, 8], 4);
    let mut writer = BoundedWriter::new(4);
    assert_eq!(
        write_length(&mut writer, usize::MAX, 0).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(writer.as_slice(), [0_u8; 0]);
}

#[test]
fn a_rejected_item_leaves_the_remaining_budget_for_later_items() {
    let layout = [field("n", 3)];
    let small = input([("n", PlcValue::I16(42))]);
    let large = input([("n", PlcValue::I16(256))]);
    let mut budget = limited(2, 4);
    assert_eq!(encode(&layout, false, &small, &mut budget).unwrap(), [42]);
    assert_eq!(
        encode(&layout, false, &large, &mut budget)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidDataType
    );
    assert_eq!(encode(&layout, false, &small, &mut budget).unwrap(), [42]);
    assert_eq!(budget.remaining_bytes(), 0);
    assert_eq!(
        budget.charge_nodes(1).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
}

#[test]
fn even_an_unrestricted_writer_cannot_exceed_the_extension_body_limit() {
    let layout = [field("s", 12)];
    // The four-byte length prefix is part of the body even when the field
    // itself does not declare a maximum.
    let text = |n| input([("s", PlcValue::String("a".repeat(n)))]);
    let mut exact = limited(MAX_STRING_BYTES, 2);
    assert_eq!(
        encode(&layout, false, &text(MAX_STRING_BYTES - 4), &mut exact)
            .unwrap()
            .len(),
        MAX_STRING_BYTES
    );
    assert_eq!(exact.remaining_bytes(), 0);
    let mut budget = Budget::new(usize::MAX);
    let error = encode(&layout, false, &text(MAX_STRING_BYTES - 3), &mut budget).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    assert_eq!(budget.remaining_bytes(), usize::MAX);
    budget.charge_nodes(PlcStruct::MAX_NODES).unwrap();
}
