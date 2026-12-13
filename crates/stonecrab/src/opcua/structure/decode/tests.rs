use std::error::Error;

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

fn optional(name: &str) -> StructureField {
    StructureField {
        is_optional: true,
        ..field(name, 3)
    }
}

fn structure(fields: &[StructureField], masked: bool, bytes: &[u8], nodes: usize) -> PlcValue {
    let mut budget = nodes;
    let decoded = decode(fields, masked, bytes, &mut budget).unwrap();
    assert_eq!(budget, 0);
    decoded
}

fn expected(entries: impl IntoIterator<Item = (String, PlcValue)>) -> PlcValue {
    PlcValue::Struct(PlcStruct::new(entries.into_iter().collect()).unwrap())
}

fn refused(fields: &[StructureField], masked: bool, bytes: &[u8], expected: ErrorKind) -> PlcError {
    let mut budget = PlcStruct::MAX_NODES;
    let error = decode(fields, masked, bytes, &mut budget).unwrap_err();
    assert_eq!(error.kind(), expected);
    assert_eq!(budget, PlcStruct::MAX_NODES);
    error
}

// Wire examples are independent of the generated codec and the write path.
fn examples() -> [(u32, Vec<u8>, PlcValue); 12] {
    [
        (1, vec![0x80], PlcValue::Bool(true)),
        (2, vec![0xfe], PlcValue::I8(-2)),
        (3, vec![0xfe], PlcValue::U8(254)),
        (4, (-1025_i16).to_le_bytes().to_vec(), PlcValue::I16(-1025)),
        (5, 0xabcd_u16.to_le_bytes().to_vec(), PlcValue::U16(0xabcd)),
        (6, i32::MIN.to_le_bytes().to_vec(), PlcValue::I32(i32::MIN)),
        (7, u32::MAX.to_le_bytes().to_vec(), PlcValue::U32(u32::MAX)),
        (8, i64::MIN.to_le_bytes().to_vec(), PlcValue::I64(i64::MIN)),
        (9, u64::MAX.to_le_bytes().to_vec(), PlcValue::U64(u64::MAX)),
        (10, (-2.5_f32).to_le_bytes().to_vec(), PlcValue::F32(-2.5)),
        (11, 1.75_f64.to_le_bytes().to_vec(), PlcValue::F64(1.75)),
        (
            12,
            vec![2, 0, 0, 0, 0xc2, 0xb5],
            PlcValue::String("µ".to_owned()),
        ),
    ]
}

#[test]
// covers: OPCUA-READ-STRUCT-DECODE
fn opcua_a_structure_with_scalar_fields_decodes_by_field_name() {
    let mut fields = Vec::new();
    let mut values = Vec::new();
    let mut wire = Vec::new();
    for (kind, bytes, value) in examples() {
        let name = format!("field {kind}");
        fields.push(field(&name, kind));
        values.push((name, value));
        wire.extend(bytes);
    }
    let decoded = structure(&fields, false, &wire, 13);
    assert_eq!(decoded, expected(values));
}

#[test]
fn opcua_a_structure_with_one_dimensional_arrays_decodes() {
    for (kind, bytes, value) in examples() {
        let mut member = list("values", kind);
        member.array_dimensions = Some(vec![1]);
        let mut wire = 1_i32.to_le_bytes().to_vec();
        wire.extend(bytes);
        let decoded = structure(&[member], false, &wire, 3);
        assert_eq!(
            decoded,
            expected([("values".to_owned(), PlcValue::List(vec![value]))])
        );
    }
}

#[test]
fn opcua_structure_distinguishes_null_empty_and_absent_values() {
    let mut strings = list("texts", 12);
    strings.array_dimensions = Some(vec![0]);
    strings.max_string_length = 2;
    let fields = [
        list("null", 1),
        list("empty", 5),
        strings,
        optional("absent"),
    ];
    let mut wire = [0_i32, -1, 0, 3, -1, 0, 2]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect::<Vec<_>>();
    wire.extend([0xc2, 0xb5]);
    let decoded = structure(&fields, true, &wire, 7);
    assert_eq!(
        decoded,
        expected([
            ("null".to_owned(), PlcValue::Null),
            ("empty".to_owned(), PlcValue::List(Vec::new())),
            (
                "texts".to_owned(),
                PlcValue::List(vec![
                    PlcValue::Null,
                    PlcValue::String(String::new()),
                    PlcValue::String("µ".to_owned()),
                ])
            )
        ])
    );
}

#[test]
fn opcua_a_structure_with_an_optional_field_mask_skips_absent_fields() {
    let fields = [optional("A"), field("B", 1), optional("C"), field("D", 4)];
    let decoded = structure(&fields, true, &[2, 0, 0, 0, 0, 99, 1, 2], 4);
    assert_eq!(
        decoded,
        expected([
            ("B".to_owned(), PlcValue::Bool(false)),
            ("C".to_owned(), PlcValue::U8(99)),
            ("D".to_owned(), PlcValue::I16(513)),
        ])
    );
    let mut full = (0..32)
        .map(|n| optional(&format!("bin{n}")))
        .collect::<Vec<_>>();
    let last = structure(&full, true, &[0, 0, 0, 0x80, 12], 2);
    assert_eq!(last, expected([("bin31".to_owned(), PlcValue::U8(12))]));
    assert_eq!(structure(&full, true, &[0; 4], 1), expected([]));
    full.push(optional("extra"));
    refused(&full, true, &[0; 4], ErrorKind::ResourceLimit);
}

#[test]
fn opcua_structure_rejects_inconsistent_masks_and_trailing_bytes() {
    let fields = [optional("flag")];
    for (masked, body) in [
        (false, &[1][..]),
        (true, &[0; 3]),
        (true, &[2, 0, 0, 0]),
        (true, &[0; 5]),
    ] {
        refused(&fields, masked, body, ErrorKind::MalformedData);
    }
    assert_eq!(structure(&[], false, &[], 1), expected([]));
}

#[test]
fn opcua_structure_checks_field_count_and_even_absent_names() {
    for name in [
        UaString::null(),
        UaString::from_bytes([0xff]),
        UaString::new(""),
        UaString::new(" bad"),
        UaString::new("a\0b"),
    ] {
        refused(
            &[StructureField {
                name,
                ..optional("ignored")
            }],
            true,
            &[0; 4],
            ErrorKind::MalformedData,
        );
    }
    refused(
        &[optional("x"), optional("x")],
        true,
        &[0; 4],
        ErrorKind::MalformedData,
    );
    let longest = "x".repeat(TagId::MAX_BYTES);
    let exact = structure(&[field(&longest, 1)], false, &[1], 2);
    assert_eq!(exact, expected([(longest.clone(), PlcValue::Bool(true))]));
    refused(
        &[field(&format!("{longest}x"), 1)],
        false,
        &[1],
        ErrorKind::ResourceLimit,
    );
    let mut all = (0..PlcStruct::MAX_FIELDS)
        .map(|n| field(&format!("f{n}"), 3))
        .collect::<Vec<_>>();
    let body = vec![1; all.len()];
    assert_eq!(
        structure(&all, false, &body, all.len() + 1),
        expected((0..all.len()).map(|n| (format!("f{n}"), PlcValue::U8(1))))
    );
    all.push(field("too many", 3));
    refused(&all, false, &body, ErrorKind::ResourceLimit);
}

#[test]
// covers: OPCUA-READ-STRUCT-NESTED
fn opcua_a_nested_structure_is_a_per_item_unsupported_error() {
    for data_type in [
        NodeId::numeric(1, 1),
        NodeId::numeric(0, 22),
        NodeId::numeric(0, 29),
        NodeId {
            namespace: 0,
            identifier: Identifier::String(UaString::new("Boolean")),
        },
    ] {
        let member = StructureField {
            data_type,
            ..field("Nested", 1)
        };
        let error = refused(
            &[member],
            false,
            &[],
            ErrorKind::Unsupported(Operation::Read),
        );
        assert!(error.to_string().contains("Nested"));
    }
    for rank in [-3, -2, 0, 2] {
        let member = StructureField {
            value_rank: rank,
            ..optional("Matrix")
        };
        let error = refused(
            &[member],
            true,
            &[0; 4],
            ErrorKind::Unsupported(Operation::Read),
        );
        assert!(error.to_string().contains("Matrix"));
    }
}

#[test]
fn opcua_struct_field_count_larger_than_the_body_fails_before_allocation() {
    let error = refused(
        &[field("a", 1), field("b", 1)],
        false,
        &[0],
        ErrorKind::ResourceLimit,
    );
    assert_eq!(
        error.source().unwrap().downcast_ref::<ParseError>(),
        Some(&ParseError::CountLimit {
            field: "structure fields",
            count: 2,
            max: 1
        })
    );
    for (kind, width) in [(1, 1), (5, 2), (6, 4), (11, 8), (12, 4)] {
        let mut wire = i32::MAX.to_le_bytes().to_vec();
        wire.extend(vec![0; width]);
        let error = refused(
            &[list("payload", kind)],
            false,
            &wire,
            ErrorKind::ResourceLimit,
        );
        assert_eq!(
            error.source().unwrap().downcast_ref::<ParseError>(),
            Some(&ParseError::CountLimit {
                field: "structure array",
                count: 2_147_483_647,
                max: 1
            })
        );
    }
}

#[test]
fn opcua_structure_rejects_bad_lengths_dimensions_and_truncated_data() {
    for mut member in [field("value", 1), list("values", 1)] {
        member.array_dimensions = Some(vec![1, 2]);
        refused(&[member], false, &[1], ErrorKind::MalformedData);
    }
    let mut bounded = list("values", 1);
    bounded.array_dimensions = Some(vec![1]);
    refused(
        &[bounded],
        false,
        &[2, 0, 0, 0, 1, 0],
        ErrorKind::ResourceLimit,
    );
    let mut text = field("name", 12);
    text.max_string_length = 1;
    refused(
        &[text],
        false,
        &[2, 0, 0, 0, 97, 98],
        ErrorKind::ResourceLimit,
    );
    refused(
        &[field("name", 12)],
        false,
        &i32::MAX.to_le_bytes(),
        ErrorKind::ResourceLimit,
    );
    for (member, body) in [
        (list("data", 3), &(-2_i32).to_le_bytes()[..]),
        (list("data", 1), &[0; 3]),
        (field("text", 12), &[1, 0, 0, 0, 0xff]),
        (field("text", 12), &[1, 0, 0, 0]),
        (field("text", 12), &[0; 2]),
        (list("texts", 12), &[1, 0, 0, 0, 1, 0, 0, 0]),
    ] {
        refused(&[member], false, body, ErrorKind::MalformedData);
    }
    for (kind, bytes, _) in examples() {
        let mut short = bytes;
        short.pop().unwrap();
        let error = scalar(&mut BoundedReader::new(&short), kind, 0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MalformedData);
    }
}

#[test]
fn opcua_structure_node_budget_is_shared_and_failed_items_do_not_consume_it() {
    let fields = [list("bits", 1), field("count", 3)];
    let wire = [2, 0, 0, 0, 1, 0, 5];
    let mut budget = 7;
    decode(&fields, false, &wire, &mut budget).unwrap();
    assert_eq!(budget, 2);
    for mut left in [budget, 4] {
        let before = left;
        assert_eq!(
            decode(&fields, false, &wire, &mut left).unwrap_err().kind(),
            ErrorKind::ResourceLimit
        );
        assert_eq!(left, before);
    }
    decode(&[field("ok", 1)], false, &[1], &mut budget).unwrap();
    assert_eq!(budget, 0);
}
