# S122. OPC UA against two independent servers

On 2026-12-13 the [asyncua suite](../../interop/asyncua/README.md)
passed all 12 selected client tests in 55.473 seconds. The
[open62541 suite](../../interop/open62541/README.md) passed all 28
in 36.259 seconds, plus 41 native checks and the public read example.
Comparing the saved test listings confirmed that the same 12 fully
qualified Rust tests ran on both servers. The client ran on macOS arm64
with Rust 1.99.1. The peers ran in Linux arm64 containers with fresh
certificates. Neither run involved physical hardware.

## Client observations

| Operation | Assertions on both servers |
| --- | --- |
| Anonymous None | Connect and close. Read Boolean, Int32, Double and String exactly. An unknown node in the same batch reports `NotFound` and `BadNodeIdUnknown`. |
| Browse | Walk the Interop namespace, check writable flags and matrix dimensions, read more than 50 discovered variables and verify per-item refusals. The one-node Objects walk reports truncation. |
| Native change of state | Accept the counter and refuse the missing tag. Receive increasing values and drain the stream on close. |
| Anonymous secure sessions | For each policy and mode with discovery on and off, check the Int32 scalar, length and final value of a 10,000-element array through 8,192-byte buffers, then write and read back 87654. |
| Protected identities | Open and close username and X.509 sessions across the same 12 secure combinations. Each policy also refuses a wrong password and an untrusted user certificate with a peer service status. |

The [session tests](../../crates/stonecrab/src/opcua/session/tests.rs)
combine Basic256Sha256, Aes128_Sha256_RsaOaep and Aes256_Sha256_RsaPss
with SIGN and SIGN_ENCRYPT. The tests pass credentials separately from
the URI. On SIGN_ENCRYPT, asyncua advertises SecurityPolicy None for the
username token. The default client refused it locally with
`Authentication` and no service status. Only this encrypted username
case adds `allow-insecure-credentials=true` in the test helper. With
consent, the correct password succeeded and the wrong one reached the
server. The client defaults are unchanged.

## Certificate checks

The [shared application check](../../crates/stonecrab/tests/support/opcua_interop.rs)
first opens and closes a trusted anonymous session. It changes only the
client application certificate and key for the second attempt.
Basic256Sha256, SIGN_ENCRYPT and the server pin stay fixed. Both errors
have kind `DeviceException`.

| Peer | Refusal | Status |
| --- | --- | --- |
| open62541 v1.5.9 | OpenSecureChannel | `BadSecurityChecksFailed` (0x80130000) |
| asyncua 2.1.0 | CreateSession | `BadCertificateUntrusted` (0x801A0000) |

The Python peer loads only the trusted application leaf into `TrustStore`.
Its `CertificateUserManager` subclass registers the user certificate
separately. Anonymous activation can pass the application leaf to that
same callback. The negative identity test uses a distinct untrusted
certificate. The six wrong-password and untrusted-user attempts produced
`BadUserAccessDenied` in the asyncua log.

## Session and channel lifetimes

The [in-process test](../../interop/asyncua/test_server.py) verifies
that asyncua revises a requested 1,000 ms Session to 5,000 ms and
leaves a 120,000 ms request unchanged. The 5,000 ms floor applies to
the Session. The [wire tests](../../crates/stonecrab/src/opcua/lifecycle_tests.rs)
request 1,000 ms Sessions and independently request 5,000 ms channel
tokens from asyncua.

With None, five reads spaced 1,100 ms apart used one TCP connection
and included at least one renewal. Each gap exceeded the original
Session request. Under each SIGN_ENCRYPT policy, reads continued for
16 seconds on one socket with at least three renewals. The transport
counts successful final OpenSecureChannel sends, including the initial
open. The same assertions run with shorter token lifetimes on open62541.

## Verification scope

The Python checks cover the 59 variables, binary values, structure
metadata, event source and method, policies, trust and transport
options. All 10 tests passed with 153 of 153 statements and 34 of 34
branch outcomes in `nodes.py` and `server.py`. This evidence does not
establish client event subscriptions, custom structure writeback or
transport fault recovery against asyncua.

The workspace passed formatting, strict Clippy, 2,834 tests, 603
doctests, rustdoc and the minimal build. The line gate covered 13,987
of 13,987 handwritten OPC UA lines. Transport reached 98.74% and testkit
97.53%. Nightly branch coverage was 1,763 of 1,790 (98.49%) for OPC UA
and 3,864 of 4,026 (95.98%) across the library. The 111 skipped tests
include the separately selected peer tests.

The crate built in a fresh Cargo home and matched all 285 reviewed paths.
The [dependency review](../../interop/asyncua/DEPENDENCIES.md) covers the
13 Python distributions and both Linux wheel sets. No wheels or Python
server files ship in the crate. [ADR-0058](../adr/0058-opcua-second-peer.md)
records E20. Each [branch run](https://github.com/TheMadBotterINC/stonecrab/actions/workflows/ci.yml?query=branch%3Atest%2Fopcua-s122-asyncua)
collects the evidence separately from the disposable client credentials.
