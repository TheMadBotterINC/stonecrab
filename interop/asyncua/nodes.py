"""The S81 address space, expressed with asyncua's native types and services."""

import asyncio
from copy import copy
from dataclasses import dataclass
from datetime import datetime, timezone
from math import e
from pathlib import Path
from uuid import UUID

from asyncua import ua
from asyncua.common.manage_nodes import create_data_type, create_encoding
from asyncua.common.structures104 import new_struct_field


async def initialize(server):
    """Use the read-only standard namespace when running inside the image."""
    cache = Path("/opt/stonecrab-asyncua")
    await server.init(cache if cache.is_file() else None)


@dataclass
class Reading:
    Id: ua.UInt32 = 42
    Value: ua.Double = 0.25
    Label: ua.String = "sample"


async def reading_type(server):
    """Pin both identifiers so either peer advertises the same wire layout."""
    base = server.nodes.base_structure_type
    dtype = await create_data_type(base, ua.NodeId(5001, 1), ua.QualifiedName("Reading", 1))
    binary = await create_encoding(dtype, ua.NodeId(5002, 1), ua.QualifiedName("Default Binary", 0))
    fields = [
        new_struct_field("Id", ua.VariantType.UInt32),
        new_struct_field("Value", ua.VariantType.Double),
        new_struct_field("Label", ua.VariantType.String),
    ]
    await dtype.write_data_type_definition(
        ua.StructureDefinition(binary.nodeid, base.nodeid, ua.StructureType.Structure, fields)
    )
    ua.register_extension_object("Reading", binary.nodeid, Reading, dtype.nodeid)
    return dtype.nodeid


def scalars():
    return {
        "Boolean": True,
        "SByte": -12,
        "Byte": 200,
        "Int16": -1234,
        "UInt16": 54321,
        "Int32": -123456789,
        "UInt32": 3123456789,
        "Int64": -1234567890123,
        "UInt64": 12345678901234567890,
        "Float": 1.5,
        "Double": e,
        "String": "stonecrab",
        "DateTime": datetime(2026, 10, 30, tzinfo=timezone.utc),
        "Guid": UUID("72962b91-fa75-4ae6-8d28-b404dc7daf63"),
        "ByteString": b"\x00\x01\xfe\xff",
        "XmlElement": ua.XmlElement("<a>1</a>"),
        "NodeId": ua.NodeId(2253),
        "ExpandedNodeId": ua.ExpandedNodeId("counter", 1),
        "StatusCode": ua.StatusCode(ua.StatusCodes.BadTimeout),
        "QualifiedName": ua.QualifiedName("qname", 1),
        "LocalizedText": ua.LocalizedText("text", "en-US"),
        "DataValue": ua.DataValue(
            ua.Variant(7, ua.VariantType.Int32),
            ua.StatusCode(ua.StatusCodes.UncertainLastUsableValue),
        ),
        "DiagnosticInfo": ua.DiagnosticInfo(AdditionalInfo="diag"),
    }


async def populate(server):
    """Populate namespace 1 after Server.init(). The caller drives tick once a second."""
    root = await server.nodes.objects.add_object(
        ua.NodeId("Interop", 1), ua.QualifiedName("Interop", 1)
    )

    async def display(node):
        text = ua.LocalizedText(node.nodeid.Identifier, "en")
        await node.write_attribute(ua.AttributeIds.DisplayName, ua.DataValue(ua.Variant(text)))

    await display(root)

    async def variable(path, kind, value, datatype=None):
        node = await root.add_variable(
            ua.NodeId(path, 1), ua.QualifiedName(path, 1), value, ua.VariantType[kind], datatype
        )
        await display(node)
        if path.startswith("writable/"):
            await node.set_writable()
        return node

    for prefix in ("scalar", "writable"):
        for name, value in scalars().items():
            await variable(f"{prefix}/{name}", name, value)
    dtype = await reading_type(server)
    for path in ("structure", "writable/structure"):
        await variable(path, "ExtensionObject", Reading(), dtype)

    async def array(path, kind, values):
        # A flat Variant has no matrix shape on the wire. Advertise the
        # dimensions separately on the variable, including zero for any length.
        node = await variable(path, kind, values)
        await node.write_value_rank(ua.ValueRank.OneDimension)
        await node.write_array_dimensions([0 if path.startswith("writable/") else len(values)])

    for name, values in (
        ("Boolean", [True, False, True]),
        ("Int32", [1, -2, 3, -4, 5]),
        ("Double", [0.5, 1.5, 2.5]),
        ("String", ["alpha", "beta", "gamma"]),
    ):
        await array(f"array/{name}", name, values)
    await array("writable/Int32Array", "Int32", [0, 0])
    for size in (4000, 10000):
        await array(f"large/Int32_{size}", "Int32", list(range(size)))
    for path in ("matrix/Int32_2x3", "writable/Int32Matrix"):
        await variable(path, "Int32", [[1, 2, 3], [4, 5, 6]])
    await variable(
        "matrix/Double_2x2x2", "Double",
        [[[1.0, 2.0], [3.0, 4.0]], [[5.0, 6.0], [7.0, 8.0]]],
    )

    counter = await variable("counter", "UInt32", 0)
    count = sequence = 0
    source = await root.add_object(
        ua.NodeId("events/Source", 1), ua.QualifiedName("events/Source", 1)
    )
    await display(source)
    await server.nodes.server.add_reference(source, ua.ObjectIds.HasEventSource)
    generator = await server.get_event_generator(ua.ObjectIds.BaseEventType, source)
    generator.event.Severity = 500
    emitting = asyncio.Lock()

    async def emit(action):
        nonlocal sequence
        # Periodic ticks and method calls share one mutable event generator.
        async with emitting:
            sequence = (sequence + 1) & 0xFFFFFFFF
            generator.event.Message = ua.LocalizedText(f"{action} {sequence}", "en-US")
            await generator.trigger()
            # asyncua 2.1 routes by emitting node only. Follow HasEventSource
            # explicitly so Server subscribers see the same event ID and source.
            forwarded = copy(generator.event)
            forwarded.emitting_node = server.nodes.server.nodeid
            await server.iserver.subscription_service.trigger_event(forwarded)

    async def fire(_parent):
        await emit("fired")
        return []

    method = await root.add_method(
        ua.NodeId("events/Fire", 1), ua.QualifiedName("events/Fire", 1), fire
    )
    await display(method)

    async def tick():
        nonlocal count
        count = (count + 1) & 0xFFFFFFFF
        await counter.write_value(count, ua.VariantType.UInt32)
        if count % 2 == 0:
            await emit("tick")

    return tick
