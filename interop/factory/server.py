# SPDX-License-Identifier: Apache-2.0
"""Read-only Modbus TCP, RTU-over-TCP and OPC UA peers for the virtual factory."""

import argparse
import asyncio
import os
import signal
from contextlib import AsyncExitStack
from datetime import datetime, timezone
from functools import partial
from pathlib import Path

from asyncua import Server, ua
from pymodbus import FramerType
from pymodbus.datastore import ModbusBaseSlaveContext, ModbusServerContext
from pymodbus.server import ModbusTcpServer

from plant import HZ, frame


class Line:
    """Update every protocol from the same immutable snapshot on one event loop."""

    def __init__(self, scenario):
        self.tick = 0
        self.current = frame(0)
        self.armed = scenario == "faults"
        self.fault_at = None

    def start_fault_timer(self):
        # Trigger once after a client starts reading. TCP readiness probes never arm it.
        if self.armed:
            self.armed = False
            self.fault_at = self.tick + HZ + 1

    def advance(self):
        self.tick += 1
        self.current = frame(self.tick, self.fault_at)


class Registers(ModbusBaseSlaveContext):
    """FC03 only. Wire address zero is logical holding register one."""

    def __init__(self, line, blocks):
        self.line = line
        self.blocks = blocks

    def validate(self, function, address, count=1):
        return function == 3 and any(
            0 <= address - base < address - base + count <= 5 for base in self.blocks
        )

    def getValues(self, function, address, count=1):
        if not self.validate(function, address, count):
            return []
        self.line.start_fault_timer()
        base = address // 10 * 10
        values = getattr(self.line.current, self.blocks[base])
        return list(values[address - base : address - base + count])


async def modbus(stack, line, host, port, framer, blocks):
    context = ModbusServerContext(slaves={1: Registers(line, blocks)}, single=False)
    peer = ModbusTcpServer(context, address=(host, port), framer=framer)
    if not await peer.listen():
        raise OSError(f"cannot start Modbus listener on port {port}")
    stack.push_async_callback(peer.shutdown)


async def publish(variables, sample):
    """Notify monitored items, keeping one source timestamp for the whole tick."""
    sampled = datetime.now(timezone.utc)
    for node, word in zip(variables, sample.cnc + sample.motor, strict=True):
        # This local write runs as the server. Clients only have read permission.
        await node.write_value(ua.DataValue(
            ua.Variant(word, ua.VariantType.UInt16), SourceTimestamp=sampled,
        ))


async def opcua(stack, line, host, port):
    peer = Server()
    # The Docker build caches the standard UA namespace in the read-only image.
    cache = Path("/opt/stonecrab-ua")
    await peer.init(cache if cache.is_file() else None)
    peer.socket_address = (host, port)
    peer.set_endpoint(f"opc.tcp://127.0.0.1:{port}/")
    peer.set_security_policy([ua.SecurityPolicyType.NoSecurity])
    peer.set_identity_tokens([ua.AnonymousIdentityToken])
    ns = await peer.register_namespace("urn:stonecrab:factory")
    variables = []
    for name, labels in (
        ("CNC", ("Speed", "Status", "Load", "Count")),
        ("Motor", ("Vibration", "Status", "Temperature", "Runtime")),
    ):
        asset = await peer.nodes.objects.add_object(ua.NodeId(name, ns), ua.QualifiedName(name, ns))
        for label in labels:
            variable = await asset.add_variable(
                ua.NodeId(f"{name}/{label}", ns), ua.QualifiedName(label, ns),
                0, varianttype=ua.VariantType.UInt16,
            )
            variables.append(variable)
    await publish(variables, line.current)
    await stack.enter_async_context(peer)
    return variables


async def serve(options, ready=partial(print, flush=True)):
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(sig, stop.set)
    host = "0.0.0.0" if options.container else "127.0.0.1"
    line = Line(options.scenario)
    async with AsyncExitStack() as stack:
        await modbus(stack, line, host, options.modbus, FramerType.SOCKET,
                     {0: "boiler", 10: "meter", 20: "environment"})
        await modbus(stack, line, host, options.rtu, FramerType.RTU, {0: "conveyor"})
        variables = await opcua(stack, line, host, options.opcua)
        ready(f"READY scenario={options.scenario} TCP={options.modbus} "
              f"RTU={options.rtu} OPCUA={options.opcua}")
        while not stop.is_set():
            try:
                await asyncio.wait_for(stop.wait(), timeout=1 / HZ)
            except TimeoutError:
                line.advance()
                await publish(variables, line.current)


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--container", action="store_true", help="container network only")
    parser.add_argument("--scenario", choices=("normal", "faults"),
                        default=os.getenv("STONECRAB_SCENARIO", "normal"))
    for name, default in (("modbus", 15020), ("rtu", 15021), ("opcua", 14840)):
        parser.add_argument(f"--{name}", type=int,
                            default=os.getenv(f"STONECRAB_{name.upper()}_PORT", str(default)))
    args = parser.parse_args()
    ports = {args.modbus, args.rtu, args.opcua}
    if len(ports) != 3 or not all(0 < port <= 65535 for port in ports):
        parser.error("three different ports in 1..65535 are required")
    if args.scenario not in ("normal", "faults"):
        parser.error("STONECRAB_SCENARIO must be normal or faults")
    return args


if __name__ == "__main__":
    asyncio.run(serve(options()))
