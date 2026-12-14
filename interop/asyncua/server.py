"""Disposable OPC UA peer for the shared Stonecrab interoperability tests."""

import asyncio
import hmac
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from asyncua import Server, ua
from asyncua.crypto.permission_rules import User, UserRole
from asyncua.crypto.truststore import TrustStore
from asyncua.crypto.validator import CertificateValidator, CertificateValidatorOptions
from asyncua.server.user_managers import CertificateUserManager

from nodes import initialize, populate


APPLICATION_URI = "urn:stonecrab:interop:open62541"
POLICIES = [
    ua.SecurityPolicyType.NoSecurity,
    ua.SecurityPolicyType.Basic256Sha256_Sign,
    ua.SecurityPolicyType.Basic256Sha256_SignAndEncrypt,
    ua.SecurityPolicyType.Aes128Sha256RsaOaep_Sign,
    ua.SecurityPolicyType.Aes128Sha256RsaOaep_SignAndEncrypt,
    ua.SecurityPolicyType.Aes256Sha256RsaPss_Sign,
    ua.SecurityPolicyType.Aes256Sha256RsaPss_SignAndEncrypt,
]


class Identities(CertificateUserManager):
    """All accepted identities have the same ordinary test-user permissions."""

    def __init__(self, pki):
        super().__init__()
        self.application = (pki / "client.cert.der").read_bytes()
        self.password = (pki / "user-password").read_bytes()
        if not self.password:
            raise ValueError("missing test password")

    def get_user(self, iserver, username=None, password=None, certificate=None):
        if username is not None or password is not None:
            if username == "stonecrab" and hmac.compare_digest(
                (password or "").encode(), self.password
            ):
                return User(role=UserRole.User, name=username)
            return None
        # For anonymous sessions asyncua passes the channel certificate,
        # if any. For X.509 it passes the verified user token certificate.
        if not certificate or certificate == self.application:
            return User(role=UserRole.User, name="anonymous")
        return super().get_user(iserver, certificate=certificate)


async def configure(pki, port, *, trust="pki", small_chunks=False, only_none=False):
    users = Identities(pki)
    # Load just the application leaf. The fixture directory also contains
    # deliberately untrusted certificates, user identities and private keys.
    with TemporaryDirectory() as directory:
        store = TrustStore([Path(directory)], [])
        if trust == "pki":
            (Path(directory) / "client.der").write_bytes(users.application)
            await store.load()
            await users.add_user(pki / "user.cert.der", "test-user")
        elif trust != "empty":
            raise ValueError("OPCUA_TRUST must be pki or empty")
    validator = CertificateValidator(
        CertificateValidatorOptions.TRUSTED_VALIDATION | CertificateValidatorOptions.PEER_CLIENT,
        store,
    )
    server = Server(user_manager=users)
    await initialize(server)
    await server.set_application_uri(APPLICATION_URI)
    server.set_server_name("Stonecrab asyncua peer")
    server.set_endpoint(f"opc.tcp://127.0.0.1:{port}")
    # Docker publishes the port on host loopback. Keep the advertised URL
    # independent of the container's bridge address.
    server.socket_address = ("0.0.0.0", port)
    server.set_match_discovery_endpoint_url(False)
    server.set_match_discovery_client_ip(False)
    await server.load_certificate(pki / "server.cert.der")
    await server.load_private_key(pki / "server.key.pem")
    server.set_certificate_validator(validator.validate)
    server.set_security_policy(POLICIES[:1] if only_none else POLICIES)
    tokens = [ua.AnonymousIdentityToken]
    if not only_none:
        tokens.extend([ua.UserNameIdentityToken, ua.X509IdentityToken])
    server.set_identity_tokens(tokens)
    if small_chunks:
        server.limits.max_recv_buffer = server.limits.max_send_buffer = 8192
        server.limits.max_chunk_count = 4
        server.limits.max_message_size = 24576
    return server, await populate(server)


async def main():
    server, tick = await configure(
        Path(os.environ.get("OPCUA_PKI_DIR", "/pki")),
        int(os.environ.get("OPCUA_PORT", "4845")),
        trust=os.environ.get("OPCUA_TRUST", "pki"),
        small_chunks=os.environ.get("OPCUA_SMALL_CHUNKS") == "1",
        only_none=os.environ.get("OPCUA_ONLY_NONE") == "1",
    )
    async with server:
        while True:
            await asyncio.sleep(1)
            await tick()


if __name__ == "__main__":
    asyncio.run(main())
