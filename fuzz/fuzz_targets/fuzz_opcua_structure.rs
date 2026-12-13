//! Decode a custom structure using either modern binary or legacy XML metadata.
//! The first four bytes give the little-endian metadata length. The remaining
//! bytes after that metadata are exactly one binary structure body.
#![no_main]

use libfuzzer_sys::fuzz_target;
use stonecrab::opcua::fuzzing::structure;
use stonecrab::{ErrorKind, PlcStruct, PlcValue};

fuzz_target!(|input: &[u8]| {
    let Some((size, bytes)) = input.split_first_chunk::<4>() else {
        return;
    };
    let Ok(length) = usize::try_from(u32::from_le_bytes(*size)) else {
        return;
    };
    let Some((definition, body)) = bytes.split_at_checked(length) else {
        return;
    };
    let mut budget = PlcStruct::MAX_NODES;
    let Ok(value) = structure(definition, body, &mut budget) else {
        assert_eq!(budget, PlcStruct::MAX_NODES);
        return;
    };
    let PlcValue::Struct(parsed) = value else {
        panic!("a resolved structure must decode to PlcStruct");
    };
    assert!(parsed.fields().len() <= PlcStruct::MAX_FIELDS);
    // Count the root, each present field and every scalar inside a list.
    let mut nodes = 1_usize;
    for (name, field) in parsed.fields() {
        assert!(!name.is_empty());
        assert!(!matches!(field, PlcValue::Struct(_)));
        nodes = nodes.checked_add(1).expect("bounded field count");
        if let PlcValue::List(values) = field {
            assert!(
                values
                    .iter()
                    .all(|v| !matches!(v, PlcValue::Struct(_) | PlcValue::List(_)))
            );
            nodes = nodes
                .checked_add(values.len())
                .expect("bounded array length");
        }
    }
    assert_eq!(budget.checked_add(nodes), Some(PlcStruct::MAX_NODES));
    drop(parsed);

    // Failure must be atomic, both before and after reading the last field.
    let insufficient = nodes.checked_sub(1).expect("structure root");
    let mut budget = insufficient;
    let error = structure(definition, body, &mut budget).expect_err("one node short");
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    assert_eq!(budget, insufficient);

    let mut trailing = body.to_vec();
    trailing.push(0);
    let mut budget = PlcStruct::MAX_NODES;
    assert!(structure(definition, &trailing, &mut budget).is_err());
    assert_eq!(budget, PlcStruct::MAX_NODES);
});
