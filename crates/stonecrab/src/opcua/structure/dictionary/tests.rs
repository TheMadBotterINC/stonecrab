use std::fmt::Write;

use super::*;
use crate::PlcValue;
use crate::opcua::structure::decode::decode;

fn dictionary(fields: &str) -> String {
    format!(
        r#"<b:TypeDictionary xmlns:b="{BINARY}" xmlns:ua="{UA}" xmlns:app="urn:app"
          TargetNamespace="urn:app" DefaultByteOrder="LittleEndian">
        <b:Import Namespace="{UA}"/>
        <b:StructuredType Name="Sample" BaseType="ua:ExtensionObject">
          {fields}
        </b:StructuredType>
    </b:TypeDictionary>"#
    )
}

fn definition(fields: &str) -> Result<Definition> {
    Ok(parse(dictionary(fields).as_bytes(), "Sample")?.unwrap())
}

#[test]
fn opcua_legacy_dictionary_resolves_only_the_exact_direct_structure() {
    let xml = format!(
        r#"<TypeDictionary xmlns="{BINARY}" xmlns:x="urn:other">
        <x:StructuredType Name="Sample"/>
        <Documentation><StructuredType Name="Sample"/></Documentation>
        <StructuredType Name="Sample2"><Field Name="extra" TypeName="String"/></StructuredType>
        <StructuredType Name="Sample" ByteOrder="LittleEndian">
          <Documentation>Names can include escaped XML.</Documentation>
          <Field Name="A&amp;B" TypeName="UInt32">
            <Documentation>Count</Documentation>
          </Field>
        </StructuredType>
    </TypeDictionary>"#
    );
    for name in ["S", "sample", "Sample3"] {
        assert!(parse(xml.as_bytes(), name).unwrap().is_none());
    }
    let ty = parse(xml.as_bytes(), "Sample").unwrap().unwrap();
    assert!(!ty.optional);
    let [field] = ty.fields.as_slice() else {
        panic!("expected exactly one field")
    };
    assert_eq!(field.name, UaString::new("A&B"));
    assert_eq!(field.data_type, NodeId::numeric(0, 7));
}

#[test]
fn opcua_legacy_dictionary_maps_every_supported_builtin_in_wire_order() {
    let kinds = [
        "Boolean", "SByte", "Byte", "Int16", "UInt16", "Int32", "UInt32", "Int64", "UInt64",
        "Float", "Double", "String",
    ];
    let fields = kinds
        .map(|s| format!(r#"<b:Field Name="v{s}" TypeName="b:{s}"/>"#))
        .join("");
    let ty = definition(&fields).unwrap();
    assert_eq!(ty.fields.len(), kinds.len());
    for ((field, kind), id) in ty.fields.iter().zip(kinds).zip(1..) {
        assert_eq!(field.name, UaString::new(format!("v{kind}")));
        assert_eq!(field.data_type, NodeId::numeric(0, id));
        assert_eq!(field.value_rank, -1);
        assert!(!field.is_optional);
    }
}

#[test]
fn opcua_legacy_dictionary_folds_only_explicit_array_counts() {
    let ty = definition(
        r#"
        <b:Field Name="NoOfSamples" TypeName="b:Int32"/>
        <b:Field Name="Count" TypeName="b:Int32"/>
        <b:Field Name="Samples" TypeName="b:Int16" LengthField="Count"/>"#,
    )
    .unwrap();
    assert!(!ty.optional);
    let [scalar, array] = ty.fields.as_slice() else {
        panic!("expected a scalar and an array")
    };
    assert_eq!(scalar.name, UaString::new("NoOfSamples"));
    assert_eq!(scalar.value_rank, -1);
    assert_eq!(array.name, UaString::new("Samples"));
    assert_eq!(array.value_rank, 1);
    assert_eq!(array.data_type, NodeId::numeric(0, 4));
}

#[test]
fn opcua_legacy_dictionary_mask_decodes_an_optional_scalar_and_array() {
    let ty = definition(
        r#"
        <b:Field Name="HasLabel" TypeName="b:Bit"/>
        <b:Field Name="HasSamples" TypeName="b:Bit" Length="1"/>
        <b:Field Name="Reserved1" TypeName="b:Bit" Length="30"/>
        <b:Field Name="Label" TypeName="b:String" SwitchField="HasLabel"/>
        <b:Field Name="Serial" TypeName="b:Byte"/>
        <b:Field Name="N" TypeName="b:Int32" SwitchField="HasSamples"/>
        <b:Field Name="Samples" TypeName="b:Byte" LengthField="N" SwitchField="HasSamples"/>"#,
    )
    .unwrap();
    assert!(ty.optional);
    assert_eq!(ty.fields.len(), 3);
    let bytes = [2, 0, 0, 0, 42, 2, 0, 0, 0, 3, 4];
    let mut budget = 5;
    let PlcValue::Struct(data) = decode(&ty.fields, ty.optional, &bytes, &mut budget).unwrap()
    else {
        panic!("expected a structure");
    };
    assert_eq!(budget, 0);
    assert_eq!(data.get("Label"), None);
    assert_eq!(data.get("Serial"), Some(&PlcValue::U8(42)));
    assert_eq!(
        data.get("Samples"),
        Some(&PlcValue::List(vec![PlcValue::U8(3), PlcValue::U8(4)]))
    );
}

#[test]
fn opcua_legacy_dictionary_refuses_custom_types_even_when_their_names_match_builtins() {
    for ty in [
        "app:Nested",
        "app:State",
        "app:Int32",
        "UInt32",
        "unknown:Int32",
        "b:DateTime",
    ] {
        let error =
            definition(&format!(r#"<b:Field Name="Reading" TypeName="{ty}"/>"#)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported(Operation::Read));
        assert!(error.to_string().contains("Reading"));
    }
    // A nested namespace declaration can change a prefix after the root.
    let xml =
        format!(r#"<c:Field xmlns:c="{BINARY}" xmlns:b="urn:app" Name="v" TypeName="b:UInt16"/>"#);
    assert_eq!(
        definition(&xml).unwrap_err().kind(),
        ErrorKind::Unsupported(Operation::Read)
    );
}

#[test]
fn opcua_legacy_dictionary_rejects_nonstandard_layouts() {
    for xml in [
        dictionary("").replace("TargetNamespace", "DefaultCharWidth"),
        dictionary("").replace("LittleEndian", "BigEndian"),
        dictionary("").replace("BaseType", r#"ByteOrder="BigEndian" BaseType"#),
        dictionary("").replace("BaseType", r#"LengthInBits="16" BaseType"#),
        dictionary("").replace("ua:ExtensionObject", "app:ExtensionObject"),
        dictionary(r#"<b:Field Name="x" TypeName="b:Int32" b:Length="4"/>"#),
        dictionary(r#"<b:Field Name="x" TypeName="b:Int32"><b:Field/></b:Field>"#),
        dictionary(r#"<b:Field Name="x" TypeName="b:Int32" Length="4"/>"#),
        dictionary(r#"<b:Field Name="x" TypeName="b:Int32" SwitchField="S" SwitchValue="1"/>"#),
    ] {
        assert_eq!(
            parse(xml.as_bytes(), "Sample").unwrap_err().kind(),
            ErrorKind::Unsupported(Operation::Read),
            "{xml}"
        );
    }
}

#[test]
fn opcua_legacy_dictionary_rejects_incompatible_array_counts() {
    let array = r#"<b:Field Name="A" TypeName="b:UInt16" LengthField="N"/>"#;
    for prefix in [
        "",
        r#"<b:Field Name="M" TypeName="b:Int32"/>"#,
        r#"<b:Field Name="N" TypeName="b:UInt32"/>"#,
        r#"<b:Field Name="N" TypeName="b:Int32" Length="2"/>"#,
        r#"<b:Field Name="N" TypeName="b:Int32" SwitchField="HasN"/>"#,
    ] {
        assert_eq!(
            definition(&format!("{prefix}{array}")).unwrap_err().kind(),
            ErrorKind::Unsupported(Operation::Read),
            "{prefix}"
        );
    }
}

#[test]
fn opcua_legacy_dictionary_rejects_unrepresentable_bit_layouts() {
    let flag = r#"<b:Field Name="P" TypeName="b:Bit"/>"#;
    let pad = r#"<b:Field Name="Reserved" TypeName="b:Bit" Length="31"/>"#;
    for fields in [
        format!(r#"{flag}{pad}<b:Field Name="X" TypeName="b:Byte" SwitchField="Other"/>"#),
        format!(r#"{flag}{pad}<b:Field Name="More" TypeName="b:Bit"/>"#),
        format!(r#"<b:Field Name="Value" TypeName="b:Int32"/>{flag}"#),
        pad.replace("31", "32"),
        pad.to_owned(),
        r#"<b:Field Name="P" TypeName="b:Bit" Length="2"/>"#.to_owned(),
        r#"<b:Field Name="P" TypeName="b:Bit" Length="0"/>"#.to_owned(),
        r#"<b:Field Name="P" TypeName="b:Bit" SwitchField="S"/>"#.to_owned(),
    ] {
        assert_eq!(
            definition(&fields).unwrap_err().kind(),
            ErrorKind::Unsupported(Operation::Read),
            "{fields}"
        );
    }
    for fields in [
        flag.to_owned(),
        format!("{flag}{pad}"),
        pad.replace("31", "-1"),
    ] {
        assert_eq!(
            definition(&fields).unwrap_err().kind(),
            ErrorKind::MalformedData
        );
    }
}

#[test]
fn opcua_legacy_dictionary_rejects_malformed_or_ambiguous_declarations() {
    let with_dtd = format!(
        "<!DOCTYPE b:TypeDictionary [<!ENTITY x 'expanded'>]>{}",
        dictionary("")
    );
    for xml in [
        b"<TypeDictionary/>".as_slice(),
        b"<",
        &[0xff],
        with_dtd.as_bytes(),
    ] {
        assert_eq!(
            parse(xml, "Sample").unwrap_err().kind(),
            ErrorKind::MalformedData
        );
    }
    let duplicate =
        dictionary("").replace("<b:Import", r#"<b:StructuredType Name="Sample"/><b:Import"#);
    assert_eq!(
        parse(duplicate.as_bytes(), "Sample").unwrap_err().kind(),
        ErrorKind::MalformedData
    );
    for fields in [
        "<b:Other/>",
        "<b:Field/>",
        r#"<b:Field Name="x"/>"#,
        r#"<b:Field Name="" TypeName="b:Int32"/>"#,
        r#"<b:Field Name=" x" TypeName="b:Int32"/>"#,
        r#"<b:Field Name="a&#xA;b" TypeName="b:Int32"/>"#,
        r#"<b:Field Name="x" TypeName="b:Int32"/><b:Field Name="x" TypeName="b:Byte"/>"#,
    ] {
        assert_eq!(
            definition(fields).unwrap_err().kind(),
            ErrorKind::MalformedData,
            "{fields}"
        );
    }
}

#[test]
fn opcua_legacy_dictionary_caps_input_nodes_namespace_expansion_and_attribute_work() {
    for xml in [
        " ".repeat(MAX_BYTES + 1),
        dictionary(&"<b:Documentation/>".repeat(usize::try_from(MAX_NODES).unwrap())),
        dictionary(&"xmlns".repeat(65)),
        dictionary(&"=".repeat(65)),
    ] {
        assert_eq!(
            parse(xml.as_bytes(), "Sample").unwrap_err().kind(),
            ErrorKind::ResourceLimit
        );
    }
}

#[test]
fn opcua_legacy_dictionary_limits_field_names_and_count() {
    let mut fields = String::new();
    for id in 0..PlcStruct::MAX_FIELDS {
        write!(fields, r#"<b:Field Name="f{id}" TypeName="b:Byte"/>"#).unwrap();
    }
    assert_eq!(
        definition(&fields).unwrap().fields.len(),
        PlcStruct::MAX_FIELDS
    );
    fields.push_str(r#"<b:Field Name="oneMore" TypeName="b:Byte"/>"#);
    assert_eq!(
        definition(&fields).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    let name = "a".repeat(TagId::MAX_BYTES + 1);
    assert_eq!(
        parse(b"", &name).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
    assert_eq!(
        definition(&format!(r#"<b:Field Name="{name}" TypeName="b:Byte"/>"#))
            .unwrap_err()
            .kind(),
        ErrorKind::ResourceLimit
    );
}
