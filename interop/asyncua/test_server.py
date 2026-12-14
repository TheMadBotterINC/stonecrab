"""Verify the test peer with its actual run-time PKI and no external connections."""

import asyncio
import os
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from asyncua import Server, ua
from asyncua.common.utils import ServiceError
from asyncua.crypto.uacrypto import load_certificate

from server import APPLICATION_URI, Identities, POLICIES, configure


PKI = Path(os.environ.get("OPCUA_PKI_DIR", "/pki"))


class PeerTests(unittest.IsolatedAsyncioTestCase):
    async def test_session_timeout_floor_is_five_seconds(self):
        server, _ = await configure(PKI, 4845)
        for requested, revised in [(1000, 5000), (120000, 120000)]:
            session = server.iserver.create_session("timeout", external=True)
            try:
                params = ua.CreateSessionParameters(RequestedSessionTimeout=requested)
                result = await session.create_session(params)
                self.assertEqual(result.RevisedSessionTimeout, revised)
            finally:
                await session.close_session()

    async def test_application_trust_is_separate_from_user_certificates(self):
        server, _ = await configure(PKI, 4845)
        validator = server.iserver.certificate_validator
        for name, status in [
            ("client", None),
            ("untrusted", ua.StatusCodes.BadCertificateUntrusted),
            ("user", ua.StatusCodes.BadCertificateUntrusted),
            ("expired-client", ua.StatusCodes.BadCertificateTimeInvalid),
        ]:
            cert = await load_certificate(PKI / f"{name}.cert.der")
            description = ua.ApplicationDescription(
                ApplicationUri=f"urn:stonecrab:interop:{name}",
                ApplicationType=ua.ApplicationType.Client,
            )
            if status is None:
                await validator(cert, description)
            else:
                with self.assertRaises(ServiceError) as caught:
                    await validator(cert, description)
                self.assertEqual(caught.exception.code, status)
        self.assertEqual((await server.get_namespace_array())[1], APPLICATION_URI)
        self.assertEqual(server.endpoint.geturl(), "opc.tcp://127.0.0.1:4845")
        self.assertEqual(server.socket_address, ("0.0.0.0", 4845))
        await server._setup_server_nodes()
        endpoints = await server.iserver.get_endpoints()
        self.assertEqual(len(endpoints), 7)
        self.assertEqual(len(set(POLICIES)), 7)
        for endpoint in endpoints:
            self.assertEqual(endpoint.EndpointUrl, server.endpoint.geturl())
            self.assertEqual(
                {token.TokenType for token in endpoint.UserIdentityTokens},
                {ua.UserTokenType.Anonymous, ua.UserTokenType.UserName, ua.UserTokenType.Certificate},
            )

    async def test_ordinary_identities_and_refusals(self):
        server, _ = await configure(PKI, 4845)
        user = server.iserver.user_manager.get_user
        password = (PKI / "user-password").read_text()
        application = (PKI / "client.cert.der").read_bytes()
        self.assertEqual(user(None).name, "anonymous")
        self.assertEqual(user(None, certificate=application).name, "anonymous")
        self.assertEqual(user(None, "stonecrab", password).name, "stonecrab")
        self.assertIsNone(user(None, "admin", password))
        self.assertIsNone(user(None, "stonecrab", "wrong", application))
        self.assertIsNone(user(None, "stonecrab", None))
        self.assertEqual(user(None, certificate=(PKI / "user.cert.der").read_bytes()).name, "test-user")
        self.assertIsNone(user(None, certificate=(PKI / "untrusted.cert.der").read_bytes()))

    async def test_empty_trust_and_restricted_transport(self):
        server, _ = await configure(PKI, 4846, trust="empty", small_chunks=True, only_none=True)
        client = await load_certificate(PKI / "client.cert.der")
        description = ua.ApplicationDescription(
            ApplicationUri="urn:stonecrab:interop:client", ApplicationType=ua.ApplicationType.Client
        )
        with self.assertRaises(ServiceError) as caught:
            await server.iserver.certificate_validator(client, description)
        self.assertEqual(caught.exception.code, ua.StatusCodes.BadCertificateUntrusted)
        self.assertIsNone(server.iserver.user_manager.get_user(
            None, certificate=(PKI / "user.cert.der").read_bytes()
        ))
        await server._setup_server_nodes()
        endpoints = await server.iserver.get_endpoints()
        self.assertEqual([e.SecurityMode for e in endpoints], [ua.MessageSecurityMode.None_])
        self.assertEqual(
            [t.TokenType for t in endpoints[0].UserIdentityTokens], [ua.UserTokenType.Anonymous]
        )
        limits = server.limits
        self.assertEqual((limits.max_recv_buffer, limits.max_send_buffer), (8192, 8192))
        self.assertEqual((limits.max_chunk_count, limits.max_message_size), (4, 24576))

    async def test_invalid_configuration_refused(self):
        with self.assertRaisesRegex(ValueError, "OPCUA_TRUST"):
            await configure(PKI, 4845, trust="all")
        with TemporaryDirectory() as root:
            folder = Path(root)
            (folder / "client.cert.der").write_bytes(b"unused")
            (folder / "user-password").touch()
            with self.assertRaisesRegex(ValueError, "password"):
                Identities(folder)


class StartupTest(unittest.TestCase):
    def test_entrypoint_updates_counter_and_exits_on_cancellation(self):
        # Enter the real application loop without opening a listener. End
        # it on its second tick and inspect the in-process address space.
        observed = []

        async def enter(peer):
            observed.append(peer)
            return peer

        async def leave(peer, *_):
            counter = peer.get_node(ua.NodeId("counter", 1))
            observed.append(await counter.read_value())

        async def sleep(seconds):
            self.assertEqual(seconds, 1)
            if len(observed) > 1:
                raise asyncio.CancelledError
            observed.append(seconds)

        with (
            patch.object(Server, "__aenter__", enter),
            patch.object(Server, "__aexit__", leave),
            patch("asyncio.sleep", sleep),
            self.assertRaises(asyncio.CancelledError),
        ):
            runpy.run_path(str(Path(__file__).with_name("server.py")), run_name="__main__")
        self.assertEqual(observed[1:], [1, 1])


if __name__ == "__main__":
    unittest.main()
