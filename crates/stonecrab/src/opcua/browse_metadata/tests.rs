use super::*;

fn variable(id: u32) -> BrowseNode {
    let address = OpcuaAddress::parse(&format!("ns=1;i={id}")).unwrap();
    BrowseNode::new(Arc::new(address), "counter")
        .unwrap()
        .with_option("node-class", "Variable")
        .unwrap()
        .with_option("browse-name", "Count")
        .unwrap()
}

#[test]
fn opcua_a_variable_item_carries_a_typed_address_and_access_flags() {
    let names = [
        "BOOL",
        "SINT",
        "USINT",
        "INT",
        "UINT",
        "DINT",
        "UDINT",
        "LINT",
        "ULINT",
        "REAL",
        "LREAL",
        "STRING",
        "DATE_AND_TIME",
    ];
    for (id, name) in (1..=13).zip(names) {
        for access in [0, 1, 2, 3, 4, 255] {
            let metadata = Attributes {
                data_type: Some(id),
                rank: Some(-1),
                access: Some(access),
                dimensions: Vec::new(),
            };
            let node = annotated(variable(42).with_parent(0), &metadata).unwrap();
            assert_eq!(node.name(), "counter");
            assert_eq!(node.parent(), Some(0));
            assert_eq!(node.options().get("data-type").unwrap(), name);
            assert_eq!(node.options().get("browse-name").unwrap(), "Count");
            assert_eq!(node.options().get("node-class").unwrap(), "Variable");
            assert_eq!(node.address().canonical(), format!("ns=1;i=42;{name}"));
            let tag = crate::Tag::new(
                crate::TagId::new("counter").unwrap(),
                Arc::clone(node.address()),
            );
            assert_eq!(
                tag.value_type(),
                OpcuaDataType::from_name(name).unwrap().value_type()
            );
            assert_eq!(tag.value_type(), node.value_type());
            assert_eq!(node.array_dimensions(), Some([].as_slice()));
            assert_eq!(node.readable(), matches!(access, 1 | 3 | 255));
            assert_eq!(node.writable(), matches!(access, 2 | 3 | 255));
        }
    }
}

#[test]
fn opcua_browse_types_without_a_suffix_preserve_the_server_type() {
    for (id, expected) in [
        (14, Some(PlcValueType::String)),
        (15, Some(PlcValueType::Bytes)),
        (16, Some(PlcValueType::String)),
        (17, Some(PlcValueType::String)),
        (19, Some(PlcValueType::String)),
        (20, Some(PlcValueType::String)),
        (21, Some(PlcValueType::Struct)),
        (28, None),
    ] {
        let metadata = Attributes {
            data_type: Some(id),
            ..Attributes::default()
        };
        let node = annotated(variable(42), &metadata).unwrap();
        assert_eq!(node.address().canonical(), "ns=1;i=42");
        assert_eq!(node.value_type(), expected);
        assert_eq!(
            node.options().get("data-type"),
            Some(&format!("ns=0;i={id}"))
        );
        assert!(!node.readable() && !node.writable(), "missing access level");
    }
}

#[test]
fn opcua_browsed_matrix_reads_the_whole_node_as_nested_lists() {
    use crate::opcua::codec::{Array, Variant, VariantValue};
    use crate::opcua::{read, value};
    use crate::{PlcValue, Tag, TagId};

    let metadata = Attributes {
        data_type: Some(6),
        rank: Some(2),
        dimensions: vec![2, 1],
        access: Some(1),
    };
    let node = annotated(variable(42), &metadata).unwrap();
    assert_eq!(node.value_type(), Some(PlcValueType::I32));
    assert_eq!(node.array_dimensions(), Some([2, 1].as_slice()));
    let tag = Tag::new(TagId::new("matrix").unwrap(), Arc::clone(node.address()));
    let query = read::node(&tag).unwrap();
    assert_eq!(query.node_id, NodeId::numeric(1, 42));
    assert_eq!(query.attribute_id, 13);
    assert_eq!(query.index_range.as_bytes(), None);
    let matrix = Variant {
        value: VariantValue::Array(Array::Int32(Some(vec![-1, 7]))),
        dimensions: Some(vec![2, 1]),
    };
    let mut budget = value::MAX_VALUE_NODES;
    let suffix = read::address(&tag).unwrap().data_type();
    assert_eq!(suffix, OpcuaDataType::DInt);
    assert_eq!(
        value::decode(matrix, suffix, &mut budget).unwrap(),
        PlcValue::List(vec![
            PlcValue::List(vec![PlcValue::I32(-1)]),
            PlcValue::List(vec![PlcValue::I32(7)]),
        ])
    );
}

#[test]
fn opcua_partial_or_inconsistent_browse_metadata_cannot_seed_writes() {
    let valid = Attributes {
        data_type: Some(6),
        rank: Some(-1),
        dimensions: Vec::new(),
        access: Some(3),
    };
    for partial in [
        Attributes {
            data_type: None,
            ..valid.clone()
        },
        Attributes {
            rank: None,
            ..valid.clone()
        },
        Attributes {
            access: None,
            ..valid.clone()
        },
    ] {
        let mut nodes = [variable(42)];
        assert!(
            !attach(&mut nodes, 0, Ok(&partial)).unwrap(),
            "partial attributes"
        );
        assert!(
            nodes.first().unwrap().error().is_none(),
            "partial node is usable"
        );
    }
    let invalid = Attributes {
        dimensions: vec![3],
        ..valid
    };
    let mut nodes = [variable(42)];
    assert!(
        !attach(&mut nodes, 0, Ok(&invalid)).unwrap(),
        "invalid shape"
    );
    assert_eq!(
        nodes.first().unwrap().error().unwrap().kind(),
        ErrorKind::MalformedData
    );
}

#[test]
fn opcua_browse_shapes_are_bounded_even_when_extents_are_missing() {
    for (rank, dimensions, expected) in [
        (Some(2), vec![3, u32::MAX], Some(vec![3, u32::MAX])),
        (Some(2), vec![], Some(vec![0, 0])),
        (Some(32), vec![], Some(vec![0; 32])),
        (Some(-3), vec![1], Some(vec![1])),
        (Some(-2), vec![], None),
        (Some(0), vec![], None),
        (None, vec![], None),
        (None, vec![2], Some(vec![2])),
    ] {
        let metadata = Attributes {
            rank,
            dimensions,
            ..Attributes::default()
        };
        let node = annotated(variable(42), &metadata).unwrap();
        assert_eq!(node.array_dimensions(), expected.as_deref());
    }
    for (rank, dimensions, kind) in [
        (33, vec![], ErrorKind::ResourceLimit),
        (33, vec![0; 33], ErrorKind::ResourceLimit),
        (-3, vec![1, 1], ErrorKind::MalformedData),
        (-1, vec![1], ErrorKind::MalformedData),
        (2, vec![1], ErrorKind::MalformedData),
    ] {
        let metadata = Attributes {
            rank: Some(rank),
            dimensions,
            ..Attributes::default()
        };
        assert_eq!(annotated(variable(42), &metadata).unwrap_err().kind(), kind);
    }
    assert_eq!(
        attach(&mut [], 0, Ok(&Attributes::default()))
            .unwrap_err()
            .kind(),
        ErrorKind::Internal
    );
}

#[cfg(feature = "testkit")]
#[test]
fn opcua_variable_attributes_are_read_in_one_batched_request() {
    use crate::opcua::OpcuaDriver;
    use crate::opcua::generated::extension_object_definition::ExtensionObjectDefinition as Service;
    use crate::opcua::generated::timestamps_to_return::TimestampsToReturn;
    use crate::opcua::responder::Device;
    use crate::opcua::service::decode_service;
    use crate::testkit::{FakeClock, FakeTransportFactory, Script, Step, block_on_with};
    use crate::{Clock, Driver};
    use std::time::Duration;

    let clock = FakeClock::default();
    let factory = FakeTransportFactory::new(clock.clone());
    let device = Device::default();
    factory.push_script(Script::strict(vec![Step::react(device.reactor())]));
    let driver = OpcuaDriver::new()
        .with_clock(Arc::new(clock.clone()))
        .with_transport_factory(Arc::new(factory.clone()));
    let config = driver
        .parse_config("opcua://fake:4840/path?security-policy=NONE")
        .unwrap();
    let deadline = Deadline::after(clock.now(), Duration::from_secs(1)).unwrap();
    let cancel = CancellationToken::new();
    let session = block_on_with(&clock, driver.open_session(&config, deadline, &cancel)).unwrap();
    let read = |ids: &[u32], capacity, cancel: &CancellationToken| {
        let mut nodes = ids.iter().copied().map(variable).collect::<Vec<_>>();
        let variables = ids
            .iter()
            .map(|&id| NodeId::numeric(1, id))
            .enumerate()
            .collect();
        block_on_with(
            &clock,
            enrich(
                &session,
                &mut nodes,
                variables,
                NonZeroUsize::new(capacity).unwrap(),
                deadline,
                cancel,
            ),
        )?;
        Ok::<_, PlcError>(nodes)
    };
    let ids = [42, 65535, 43];
    let nodes = read(&ids, 12, &cancel).unwrap();
    assert_eq!(device.reads(), 1);
    let sent = factory.probes().first().unwrap().sent();
    let Service::ReadRequest {
        nodes_to_read: Some(queries),
        timestamps_to_return,
        ..
    } = decode_service(sent.last().unwrap().get(24..).unwrap()).unwrap()
    else {
        panic!("metadata request")
    };
    assert_eq!(
        timestamps_to_return,
        TimestampsToReturn::TimestampsToReturnNeither
    );
    assert_eq!(queries.len(), 12);
    for (id, group) in ids.into_iter().zip(queries.as_chunks::<4>().0) {
        for (attribute, query) in (14..=17).zip(group) {
            assert_eq!(query.node_id, NodeId::numeric(1, id));
            assert_eq!(query.attribute_id, attribute);
            assert_eq!(query.index_range.as_bytes(), None);
            assert_eq!(query.data_encoding.name.as_bytes(), None);
        }
    }
    assert_eq!(
        nodes.first().unwrap().address().canonical(),
        "ns=1;i=42;DINT"
    );
    let denied = nodes.get(1).unwrap().error().unwrap();
    assert_eq!(denied.status().unwrap().code(), 0x8034_0000);
    assert_eq!(denied.error().kind(), ErrorKind::NotFound);
    assert_eq!(
        nodes.last().unwrap().address().canonical(),
        "ns=1;i=43;DINT"
    );
    let cached = read(&[42, 43], 12, &cancel).unwrap();
    assert_eq!(device.reads(), 1);
    assert_eq!(
        cached.first().unwrap().address().canonical(),
        "ns=1;i=42;DINT"
    );
    let tag = crate::Tag::new(
        crate::TagId::new("setpoint").unwrap(),
        Arc::clone(variable(42).address()),
    );
    let write_node = crate::opcua::read::node(&tag).unwrap();
    let attributes = block_on_with(
        &clock,
        attributes::resolve(
            &session,
            &write_node,
            NonZeroUsize::new(12).unwrap(),
            deadline,
            &cancel,
        ),
    )
    .unwrap();
    assert_eq!(attributes.data_type, Some(6));
    assert_eq!(attributes.rank, Some(-1));
    assert_eq!(attributes.access, Some(3));
    assert_eq!(
        device.reads(),
        1,
        "write metadata reuses the browse session cache"
    );
    read(&ids, 12, &cancel).unwrap();
    assert_eq!(device.reads(), 2, "refusals are not cached");
    read(&[44, 45], 3, &cancel).unwrap();
    assert_eq!(device.reads(), 6, "each variable splits at three fields");
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert_eq!(
        read(&[45], 12, &stopped).unwrap_err().kind(),
        ErrorKind::Cancelled
    );
    assert_eq!(device.reads(), 6);
}
