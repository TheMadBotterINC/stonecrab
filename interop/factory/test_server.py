# SPDX-License-Identifier: Apache-2.0
"""Driver-independent wire and lifecycle checks, exclusively on IPv4 loopback."""

import asyncio
import os
import runpy
import socket
import sys
import unittest
from contextlib import AsyncExitStack, ExitStack, redirect_stderr
from io import StringIO
from unittest.mock import patch

from asyncua import Client, ua
from pymodbus import FramerType
from pymodbus.client import AsyncModbusTcpClient

import server
from plant import HZ, frame

LOCAL = "127.0.0.1"


class Contract(unittest.TestCase):
    def test_configuration(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(sys, "argv", ["server.py"]):
            args = server.options()
            self.assertEqual((args.modbus, args.rtu, args.opcua), (15020, 15021, 14840))
            self.assertEqual(args.scenario, "normal")
            self.assertFalse(args.container)
            for env in ({"STONECRAB_MODBUS_PORT": "15021"}, {"STONECRAB_RTU_PORT": "0"},
                        {"STONECRAB_OPCUA_PORT": "65536"}, {"STONECRAB_SCENARIO": "oops"}):
                with patch.dict(os.environ, env), redirect_stderr(StringIO()), self.assertRaises(SystemExit) as err:
                    runpy.run_path(server.__file__, run_name="__main__")
                self.assertEqual(err.exception.code, 2)

    def test_register_boundaries_and_fault_timing(self):
        line = server.Line("faults")
        peer = server.Registers(line, {0: "boiler", 10: "meter", 20: "environment"})
        self.assertEqual(peer.getValues(3, 4, 2), [])
        self.assertEqual(peer.getValues(3, 5), [])
        self.assertEqual(peer.getValues(4, 0), [])
        self.assertIsNone(line.fault_at)
        for tick in range(5 * HZ):
            sample = frame(tick, HZ + 1)
            self.assertEqual(peer.getValues(3, 0, 5), list(sample.boiler))
            self.assertEqual(peer.getValues(3, 10, 5), list(sample.meter))
            self.assertEqual(peer.getValues(3, 20, 5), list(sample.environment))
            line.advance()


def temporary_ports():
    with ExitStack() as stack:
        ports = []
        for _ in range(3):
            sock = stack.enter_context(socket.socket())
            sock.bind((LOCAL, 0))
            ports.append(sock.getsockname()[1])
    return ports


class Wire(unittest.IsolatedAsyncioTestCase):
    async def test_bind_failure_is_reported(self):
        async with AsyncExitStack() as stack:
            with socket.socket() as sock:
                sock.bind((LOCAL, 0))
                sock.listen()
                with self.assertRaisesRegex(OSError, "cannot start Modbus"):
                    await server.modbus(stack, server.Line("normal"), LOCAL,
                                        sock.getsockname()[1], FramerType.SOCKET, {0: "boiler"})

    async def test_real_clients_and_shutdown(self):
        tcp, rtu, opcua = temporary_ports()
        args = ["server.py", "--modbus", str(tcp), "--rtu", str(rtu),
                "--opcua", str(opcua), "--scenario", "faults"]
        with patch.object(sys, "argv", args):
            opts = server.options()
        loop = asyncio.get_running_loop()
        # Generating stack traces for all asyncua namespace imports can stall initialization.
        loop.set_debug(False)
        ready = loop.create_future()
        async with asyncio.timeout(20), asyncio.TaskGroup() as tasks:
            with patch.object(loop, "add_signal_handler") as signals:
                tasks.create_task(server.serve(opts, ready.set_result))
                self.assertIn("READY scenario=faults", await ready)
                stop = signals.call_args.args[1]
            async with (Client(f"opc.tcp://{LOCAL}:{opcua}/") as client,
                        AsyncModbusTcpClient(LOCAL, port=tcp) as mb,
                        AsyncModbusTcpClient(LOCAL, port=rtu, framer=FramerType.RTU) as belt):
                labels = ("CNC/Speed", "CNC/Status", "CNC/Load", "CNC/Count",
                          "Motor/Vibration", "Motor/Status", "Motor/Temperature", "Motor/Runtime")
                nodes = [client.get_node(f"ns=2;s={label}") for label in labels]
                self.assertEqual(await nodes[0].read_data_type_as_variant_type(), ua.VariantType.UInt16)
                with self.assertRaises(ua.UaStatusCodeError):
                    await nodes[0].write_value(1, ua.VariantType.UInt16)
                self.assertTrue((await mb.write_register(0, 0)).isError())
                self.assertTrue((await mb.read_holding_registers(5)).isError())
                phases = []
                while phases != [0, 1, 0]:
                    flags = []
                    for peer, offset in ((mb, 0), (mb, 10), (mb, 20), (belt, 0)):
                        result = await peer.read_holding_registers(offset, count=5)
                        self.assertEqual(len(result.registers), 5)
                        flags.append(result.registers[1])
                    values = await client.read_values(nodes)
                    self.assertEqual(values[0], 1200 + 8 * values[2])
                    flags.extend((values[1], values[5]))
                    # Reads on different sockets can straddle a tick boundary.
                    if len(set(flags)) == 1 and phases[-1:] != flags[:1]:
                        phases.append(flags[0])
                    await asyncio.sleep(0.1)
            stop()
