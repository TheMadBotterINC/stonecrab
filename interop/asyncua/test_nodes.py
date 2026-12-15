"""In-process S81 peer tests. No sockets, credentials or external clock needed."""

import asyncio
import struct
import unittest

from asyncua import Server, ua
from asyncua.common.utils import Buffer
from asyncua.ua import ua_binary

from nodes import Reading, initialize, populate


def roundtrip(variant):
    return ua_binary.variant_from_binary(Buffer(ua_binary.variant_to_binary(variant)))


class NamespaceTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.server = Server()
        await initialize(self.server)
        await self.server.set_application_uri("urn:stonecrab:interop:open62541")
        self.tick = await populate(self.server)
        self.root = self.node("Interop")

    def node(self, identifier):
        return self.server.get_node(ua.NodeId(identifier, 1))

    async def test_browse_access_and_scalar_wire_types(self):
        self.assertIn(self.root, await self.server.nodes.objects.get_children())
        children = await self.root.get_children()
        self.assertEqual(len(children), 61)
        for node in [self.root, *children]:
            name = node.nodeid.Identifier
            self.assertEqual(await node.read_browse_name(), ua.QualifiedName(name, 1))
            self.assertEqual(await node.read_display_name(), ua.LocalizedText(name, "en"))
        variables = await self.root.get_variables()
        self.assertEqual(len(variables), 59)
        for node in variables:
            name = node.nodeid.Identifier
            with self.subTest(name=name):
                expected = {ua.AccessLevel.CurrentRead}
                if name.startswith("writable/"):
                    expected.add(ua.AccessLevel.CurrentWrite)
                self.assertEqual(await node.get_access_level(), expected)
                self.assertEqual(await node.get_user_access_level(), expected)
                data = await node.read_data_value()
                self.assertIsNotNone(data.SourceTimestamp)
                self.assertIsNotNone(data.ServerTimestamp)
                self.assertEqual(roundtrip(data.Value), data.Value)
        special = {ua.VariantType.Null, ua.VariantType.Variant, ua.VariantType.ExtensionObject}
        for kind in set(ua.VariantType) - special:
            with self.subTest(kind=kind):
                fixed = self.node(f"scalar/{kind.name}")
                writable = self.node(f"writable/{kind.name}")
                self.assertEqual(await fixed.read_value_rank(), -1)
                self.assertEqual(await fixed.read_data_type(), ua.NodeId(kind.value))
                self.assertEqual((await fixed.read_data_value()).Value.VariantType, kind)
                self.assertEqual(await fixed.read_value(), await writable.read_value())
        self.assertEqual(await self.node("scalar/Int32").read_value(), -123456789)
        self.assertEqual(await self.node("scalar/UInt64").read_value(), 12345678901234567890)
        self.assertEqual(await self.node("scalar/ByteString").read_value(), b"\x00\x01\xfe\xff")
        text = await self.node("scalar/LocalizedText").read_value()
        self.assertEqual(text, ua.LocalizedText("text", "en-US"))
        diagnostic = await self.node("scalar/DiagnosticInfo").read_value()
        self.assertEqual(diagnostic.AdditionalInfo, "diag")
        inner = await self.node("scalar/DataValue").read_value()
        self.assertEqual(inner.Value.Value, 7)
        self.assertEqual(inner.StatusCode, ua.StatusCode(ua.StatusCodes.UncertainLastUsableValue))

    async def test_values_ranks_and_dimensions(self):
        for name, shape, expected in (
            ("array/Boolean", [3], [True, False, True]),
            ("array/Int32", [5], [1, -2, 3, -4, 5]),
            ("array/Double", [3], [0.5, 1.5, 2.5]),
            ("array/String", [3], ["alpha", "beta", "gamma"]),
            ("writable/Int32Array", [0], [0, 0]),
            ("large/Int32_4000", [4000], list(range(4000))),
            ("large/Int32_10000", [10000], list(range(10000))),
            ("matrix/Int32_2x3", [2, 3], [[1, 2, 3], [4, 5, 6]]),
            ("writable/Int32Matrix", [2, 3], [[1, 2, 3], [4, 5, 6]]),
            ("matrix/Double_2x2x2", [2, 2, 2], [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]),
        ):
            with self.subTest(name=name):
                node = self.node(name)
                self.assertEqual(await node.read_value_rank(), len(shape))
                self.assertEqual(await node.read_array_dimensions(), shape)
                self.assertEqual(await node.read_value(), expected)
        array = self.node("writable/Int32Array")
        await array.write_value([3, 5, 7], ua.VariantType.Int32)
        self.assertEqual(await array.read_value(), [3, 5, 7])
        self.assertEqual(await array.read_array_dimensions(), [0])

    async def test_reading_metadata_and_whole_value_write(self):
        dtype, encoding = self.node(5001), self.node(5002)
        definition = await dtype.read_attribute(ua.AttributeIds.DataTypeDefinition)
        layout = roundtrip(definition.Value).Value
        self.assertEqual(layout.DefaultEncodingId, encoding.nodeid)
        self.assertEqual(layout.StructureType, ua.StructureType.Structure)
        self.assertEqual(
            [(f.Name, f.DataType, f.ValueRank, f.IsOptional) for f in layout.Fields],
            [
                ("Id", ua.NodeId(7), -1, False),
                ("Value", ua.NodeId(11), -1, False),
                ("Label", ua.NodeId(12), -1, False),
            ],
        )
        self.assertEqual(await encoding.read_browse_name(), ua.QualifiedName("Default Binary", 0))
        self.assertIn(encoding, await dtype.get_referenced_nodes(refs=ua.ObjectIds.HasEncoding))
        fixed = self.node("structure")
        writable = self.node("writable/structure")
        for node in (fixed, writable):
            self.assertEqual(await node.read_data_type(), dtype.nodeid)
            self.assertEqual(await node.read_value(), Reading(42, 0.25, "sample"))
        # A binary ExtensionObject from an independent writer with UTF-8 text.
        label = "updated 水".encode()
        body = struct.pack("<Idi", 73, -3.5, len(label)) + label
        wire = bytes.fromhex("16 01 01 8a 13 01") + struct.pack("<i", len(body)) + body
        await writable.write_value(ua_binary.variant_from_binary(Buffer(wire)))
        self.assertEqual(await writable.read_value(), Reading(73, -3.5, "updated 水"))
        self.assertEqual(await fixed.read_value(), Reading(42, 0.25, "sample"))

    async def test_counter_and_events_on_the_source(self):
        class Handler:
            def __init__(self):
                self.queue = asyncio.Queue()

            def event_notification(self, event):
                self.queue.put_nowait(event)

        async def subscribe(node):
            handler = Handler()
            subscription = await self.server.create_subscription(20, handler)
            self.addAsyncCleanup(subscription.delete)
            await subscription.subscribe_events(node)
            return handler.queue

        source = self.node("events/Source")
        server = self.server.nodes.server
        sources = await server.get_referenced_nodes(refs=ua.ObjectIds.HasEventSource)
        self.assertIn(source, sources)
        self.assertIn(ua.EventNotifier.SubscribeToEvents, await source.read_event_notifier())
        queue = await subscribe(source)
        forwarded_queue = await subscribe(server)
        counter = self.node("counter")
        self.assertEqual(await counter.read_value(), 0)
        await self.tick()
        self.assertEqual(await counter.read_value(), 1)
        await self.tick()
        self.assertEqual(await counter.read_value(), 2)
        event = await asyncio.wait_for(queue.get(), 2)
        self.assertEqual(event.SourceNode, source.nodeid)
        self.assertEqual(event.Severity, 500)
        self.assertEqual(event.Message, ua.LocalizedText("tick 1", "en-US"))
        forwarded = await asyncio.wait_for(forwarded_queue.get(), 2)
        self.assertEqual(forwarded.SourceNode, event.SourceNode)
        self.assertEqual(forwarded.EventId, event.EventId)
        self.assertEqual(forwarded.Time, event.Time)
        await self.root.call_method(self.node("events/Fire"))
        fired = await asyncio.wait_for(queue.get(), 2)
        self.assertEqual(fired.Message, ua.LocalizedText("fired 2", "en-US"))
        self.assertEqual(await counter.read_value(), 2)
