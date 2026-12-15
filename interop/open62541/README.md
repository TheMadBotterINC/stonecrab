# Stonecrab open62541 interoperability peer

The independent OPC UA peer of milestone M3 (slice S81): an OPC UA server and a check client
built on open62541 v1.5.9 (C, MPL-2.0), a stack that shares no code with Stonecrab or with
Eclipse Milo. The `interop-opcua` job of `.github/workflows/ci.yml` and `mise run
interop-opcua` build it, run the checks below against it and keep the evidence. It is outside
`mise run interop`, which stays the Modbus TCP peers, until the peer has proved stable. S90 adds an ignored Stonecrab channel test: HEL/ACK, policy-None OPN Issue,
CLO without awaiting a response, and request/sequence counter handoff to the lane.
S91/S92 also verify public anonymous None session connect/read/close. S105 adds an OPN-only
Basic256Sha256 SIGN and SIGN_ENCRYPT probe with ephemeral client/server PKI. Later
checks cover secure sessions, protected reads and writes, browse and subscriptions.
The harness exports STONECRAB_INTEROP_OPEN62541_PKI_DIR only for the duration of the run.

## First-party statement and provenance

The recipe in this directory (`Dockerfile`, `main.c`, `client_check.c`, `pki.sh`,
`serve.sh`, `check.sh`, `interop.sh`) is first-party and Apache-2.0 (`PROVENANCE.toml` lists
the files). `main.c` and `client_check.c` are written from the public API of open62541
v1.5.9; none of its source, and none of its examples, is copied. open62541 itself is not in
this repository: the Dockerfile fetches it, builds it inside the image and links it
statically into the two programs.

What is pinned:

- the base image `debian:trixie-slim` by index digest (both `FROM` lines), the digest of
  `interop/libmodbus/Dockerfile`;
- open62541 by the commit of the tag v1.5.9, `05c2b389b65cc35884eb40d800301af1f3d130cf`
  (resolved with `git ls-remote` on 2026-10-30; v1.5.9 is a lightweight tag). The Dockerfile
  fetches by tag and stops unless `git rev-parse HEAD` is that commit, so a moved tag cannot
  change what is built.

What is not pinned, on purpose: the Debian packages. OpenSSL (`libssl-dev` for the build,
`libssl3t64` and `openssl` in the image) is whatever Debian 13 ships when the image is built,
3.5.7 on 2026-10-30. The security archive keeps only the newest version of a package, so an
exact pin, as `interop/libmodbus` has for libmodbus, would fail the weekly scheduled run at
the first security update. `image-digest.txt` in the evidence records the versions of the
run. To move the source, change `OPEN62541_TAG` and `OPEN62541_COMMIT` in the Dockerfile,
rebuild, and record the new values here and in `PROVENANCE.toml`.

Encryption is open62541's OpenSSL backend (`UA_ENABLE_ENCRYPTION=OPENSSL`), inside the image
only; the crate links no OpenSSL. The image runs as an unprivileged user (uid 10001).

## What it serves

Every start of the container makes a new PKI with `openssl` (`pki.sh`): a server
application certificate and, so that trust can be tested, a trusted client application
certificate, an untrusted one, and a trusted X.509 user identity, all 2048-bit RSA, self-signed
leaves valid from the day before for 30 days, with the user name `stonecrab` and a random
password. Nothing of it is in the image or in the repository. The server's certificate
carries the application URI `urn:stonecrab:interop:open62541` and names `localhost`,
`127.0.0.1` and the advertised host.

| Aspect | The server |
| --- | --- |
| Policies | None, Basic256Sha256, Aes128Sha256RsaOaep, Aes256Sha256RsaPss; Sign and SignAndEncrypt for the three secure ones (seven endpoints). Basic128Rsa15 and Basic256 (deprecated, E16) are not offered |
| Identities | anonymous, user name (`stonecrab`), X.509 (the user certificate, validated against the user token trust list) |
| Trust | the secure channel trusts the client certificate only, the session trusts the user certificate only; `OPCUA_TRUST=empty` trusts nothing |
| Session timeout | 5000 ms ceiling (`OPCUA_MAX_SESSION_TIMEOUT_MS`) |
| Chunk limits | default 64 KiB buffers; `OPCUA_SMALL_CHUNKS=1` gives 8192-byte chunks, at most 4 per message and 24 KiB per message |
| Advertised address | `OPCUA_ADVERTISED_HOST` and `OPCUA_PORT`, which `interop.sh` sets to the address the container is reached on; see "Behaviors to know" |

The namespace is `urn:stonecrab:interop:open62541`, index 1 (the application URI is the
namespace URI). Everything is below the object `ns=1;s=Interop`, with string node ids:

| Node id | What |
| --- | --- |
| `scalar/<T>` | every built-in type but Variant and ExtensionObject (see `structure`) with a fixed sample (Boolean, SByte, Byte, Int16, UInt16, Int32, UInt32, Int64, UInt64, Float, Double, String, DateTime, Guid, ByteString, XmlElement, NodeId, ExpandedNodeId, StatusCode, QualifiedName, LocalizedText, DataValue, DiagnosticInfo), read only; `Int32` is -123456789 |
| `writable/<T>` | the same, initialized alike, read and write |
| `array/Boolean`, `array/Int32`, `array/Double`, `array/String` | arrays of 3, 5, 3 and 3 elements; `writable/Int32Array` takes any length |
| `large/Int32_4000`, `large/Int32_10000` | 16 KB and 40 KB arrays of 0..N-1, to cross chunk boundaries (the 40 KB one does not fit the small limits and is answered `BadResponseTooLarge`) |
| `matrix/Int32_2x3`, `matrix/Double_2x2x2` | value rank 2 and 3 with their dimensions |
| `counter` | UInt32, plus one every second |
| `structure` | a read-only ExtensionObject of type `Reading` (type `ns=1;i=5001`, binary encoding `ns=1;i=5002`) with `Id` 42 (UInt32), `Value` 0.25 (Double) and `Label` "sample" (String) |
| `writable/structure` | a separate read-write `Reading` initialized to the same values |
| `events/Source` | an event source (BaseEventType, severity 500, message `tick N`, every 2000 ms; `OPCUA_EVENT_PERIOD_MS`); also an event source of the Server object |
| `events/Fire` | a method with no arguments that fires one more event |

A write to a read-only node is answered `BadUserAccessDenied`, not `BadNotWritable`. A
variable's value type is its data type (no abstract types), and the matrices and arrays carry
`ArrayDimensions`.

## The three answers (open62541 v1.5.9)

Citations are paths and lines in the source at commit `05c2b389...`; each answer was also
measured by the checks of `check.sh` against the built image.

**Minimum session timeout: there is none.** `CreateSession` takes the requested timeout
as is when it is greater than 0 and not greater than the server's `maxSessionTimeout`;
otherwise (0, or too large) it uses the ceiling, which defaults to one hour
(`src/server/ua_services_session.c:446-449`; `plugins/ua_config_default.c:485`). The
lifetime is renewed by every service call (`src/server/ua_services.c:279-283`) and checked
when the session is used (`src/server/ua_services_session.c:185-191` and `:218-224`, so an
expired session is refused at once, with `BadSessionIdInvalid`, or `BadSessionClosed` on its
channel, `src/server/ua_server_binary.c:414-427`) and by a housekeeping callback every 1000 ms, which removes it
(`src/server/ua_server.c:499-505` and `:1290-1292`; `src/server/ua_services_session.c:158-168`).
Measured with the 5000 ms ceiling: a 1000 ms session is alive after 300 ms and gone after
3000 ms, a 100 ms session is gone after 300 ms, and a 60000 ms request is cut to the ceiling
(gone after 7000 ms). So renewal tests against this peer can use timeouts of a few hundred
milliseconds; the ceiling is `OPCUA_MAX_SESSION_TIMEOUT_MS`.

**TransferSubscriptions and Republish: both are supported.** Both services are in the
service table when subscriptions are built (`src/server/ua_services.c:95-117`, under
`UA_ENABLE_SUBSCRIPTIONS`, which is on by default, `CMakeLists.txt:114`).
`Service_Republish` answers a message from the subscription's retransmission queue and
`BadMessageNotAvailable` for one that is not there
(`src/server/ua_services_subscription.c:479-522`); the queue is on
(`plugins/ua_config_default.c:493`). `Service_TransferSubscriptions` moves the monitored
items, the notification queue and the retransmission queue to the calling session and can
send the initial values (`src/server/ua_services_subscription.c:552-740`). When a session
times out its subscriptions are detached, not deleted, so that a later session can take them
(`src/server/ua_services_session.c:77-92`). The default access control decides who may
transfer (`plugins/ua_accesscontrol_default.c:206-318`, registered at `:392`): for two
anonymous sessions both must be on a secure channel (not None) and have the same client
application URI; for authenticated sessions the user identity must be the same. Measured:
on Basic256Sha256 SignAndEncrypt a second session of the same application takes a
subscription by `TransferSubscriptions` (`Good`, anonymous and with a user name token);
on SecurityPolicy None the same transfer is `BadUserAccessDenied`; `Republish` of an
acknowledged message is `BadMessageNotAvailable`, so the service is dispatched. The measured
transfer reported no available sequence numbers, because the client had acknowledged every
message; a `Republish` of a message that is still in the queue is therefore read from the
source, not measured. This answers the open question of E19: the peer can carry the
caller's "end with Disconnected, then re-subscribe" and also TransferSubscriptions across a
channel loss on a secure policy.

**Aes256Sha256RsaPss under the OpenSSL backend: it works.** The policy has its own file in
the OpenSSL plugin (`plugins/crypto/openssl/securitypolicy_aes256sha256rsapss.c`): the
asymmetric signature is RSA-PSS with SHA-256 (`:244` verify, `:515` sign), the asymmetric
encryption is RSA-OAEP with SHA-256 (padding length 66, `:24`, `:525`; URI
`rsa-oaep-sha2-256`, `:633`), keys of 2048 to 4096 bits (`:29-30`) and the certificate-signature
functions are PKCS#1 v1.5 SHA-256 (`:370-391`). The PSS helpers set the salt length to
the digest length and the MGF1 hash to SHA-256
(`plugins/crypto/openssl/securitypolicy_common.c:138-148` verify, `:642-653` sign), which are
the parameters of the specification. The policy is added by
`UA_ServerConfig_addSecurityPolicyAes256Sha256RsaPss` (`plugins/ua_config_default.c:846-878`),
and the policy file has no conditional on the OpenSSL version. Measured: this image (OpenSSL 3.5.7)
connects with Aes256Sha256RsaPss SignAndEncrypt and reads the counter, as it does with
Aes128Sha256RsaOaep and Basic256Sha256.

## Behaviors to know

- **Trust lists.** A policy and a certificate group are set up the way `main.c` does it:
  `UA_CertificateGroup_Memorystore` with an explicit list, before the policies. The
  helper `UA_ServerConfig_setDefaultWithSecurityPolicies` does something else with an empty
  list: it logs "Empty trustlist passed" and keeps its accept-all verification
  (`plugins/ua_config_default.c:1452-1456`). The same holds for the client's
  `UA_ClientConfig_setDefaultEncryption` (`:2310-2314`): an open62541 client with no trust
  list trusts every server. With an explicit empty list the server refuses a secure channel
  with `BadSecurityChecksFailed` (measured), an untrusted client certificate likewise, and an
  X.509 user token that is not in the user list is `BadIdentityTokenRejected`.
- **A leaf certificate must not be a CA.** The OpenSSL verifier refuses a certificate that is
  a CA (`CA:TRUE` with the key usages keyCertSign and cRLSign) with `BadCertificateUseNotAllowed`
  (`plugins/crypto/openssl/certificategroup.c:461-475` and `:635`) and needs a start time
  strictly in the past (`:598`); `pki.sh` makes `CA:FALSE` leaves valid from the day before.
- **Endpoint URLs.** `GetEndpoints` mirrors back the endpoint URL the client asked with
  (`src/server/ua_services_discovery.c:554-562`), whatever the server advertises; the
  server also adds the hostname and port of each listen socket to its discovery URLs
  (`src/server/ua_server_binary.c:710-735` and `:786-793`: in a container, the container's
  hostname). `FindServers` lists those and the advertised
  `opc.tcp://OPCUA_ADVERTISED_HOST:OPCUA_PORT` that `main.c` puts first, which `interop.sh`
  sets to `127.0.0.1` and the published port. Because `GetEndpoints` mirrors the URL, a client
  that dials a proxy gets endpoints at the proxy's address; only a client that follows the
  discovery URLs of `FindServers` sees the advertised one, so behind a proxy set both
  variables to the proxy's address.
- **User name over None.** The server refuses a user name token on a None channel unless
  `OPCUA_ALLOW_NONE_PASSWORD=1` (`allowNonePolicyPassword`,
  `src/server/ua_services_session.c:855-861`).
- **Chunk limits.** With `OPCUA_SMALL_CHUNKS=1` the server proposes 8192-byte buffers,
  4 chunks and 24576 bytes per message (`src/server/ua_server_binary.c:620-662`); a client
  that asks for a larger message is answered `BadResponseTooLarge`.

## Checks

`check.sh` runs inside the image (`docker run --rm stonecrab-interop-open62541:local check`)
with open62541's own client (`client_check.c`). It starts servers from the
container's fresh PKI and reports one line per check.

- reads of `counter` with None, and with Basic256Sha256 (Sign and SignAndEncrypt),
  Aes128Sha256RsaOaep and Aes256Sha256RsaPss, and with the user name and X.509 tokens
- refusals for an untrusted client certificate, an X.509 token outside the user list, a client that
  trusts another certificate than the server's, and, on a server started with an empty
  trust list, the client certificate that is otherwise trusted (`BadSecurityChecksFailed`)
- sample values, dimensions, the structure's encoding, accepted and refused writes
  of Int32 and Reading, event delivery and 16 KB and 40 KB reads with and without
  the small limits
- the three answers above and `GetEndpoints` and `FindServers` with another advertised host

## Build and run

From the repository root, with Docker running:

```sh
docker build -f interop/open62541/Dockerfile -t stonecrab-interop-open62541:local .
docker run --rm stonecrab-interop-open62541:local check
docker run -d --name stonecrab-interop-open62541 -p 127.0.0.1:4840:4840 \
  -e OPCUA_PORT=4840 -e OPCUA_ADVERTISED_HOST=127.0.0.1 stonecrab-interop-open62541:local
docker rm -f stonecrab-interop-open62541
```

`mise run interop-opcua` (`interop/open62541/interop.sh run`) builds, starts the server,
waits for a real OPC UA Hello to be answered with an Acknowledge through the published port,
runs the checks, copies the client side of the PKI and writes the evidence. It needs the
`docker` binary and a running daemon and fails with a message naming the missing piece
otherwise. The image builds open62541 on every platform Docker offers; the first build takes
a few minutes natively and longer under emulation.

- Evidence, in `target/interop-evidence/open62541/`: `image-digest.txt` (image id,
  architecture, base images, source tag and commit, OpenSSL versions), `check.txt` (the output
  of the checks) and `server.log` (never a key or a password). The image id depends on the
  platform that built it.
- The PKI's client side, for the driver's tests, in `target/interop-pki/open62541/` (git
  ignores `target/`): `client.cert.der` and `.pem`, `client.key.*`, `untrusted.*`, `user.*`,
  `server.cert.*` and `user-password`. It is the only key material that leaves the container,
  it is made at run time, it is never uploaded by CI and `stop` removes it (only those
  files, never the directory), so a test step must run before `stop`.

`interop.sh` takes `INTEROP_OPEN62541_PORT` (default 4840), `INTEROP_EVIDENCE_DIR` and
`INTEROP_PKI_DIR`. The container takes the variables listed at the top of `main.c`
(`OPCUA_PORT`, `OPCUA_ADVERTISED_HOST`, `OPCUA_TRUST`, `OPCUA_SMALL_CHUNKS`,
`OPCUA_MAX_SESSION_TIMEOUT_MS`, `OPCUA_MAX_TOKEN_LIFETIME_MS`, `OPCUA_EVENT_PERIOD_MS`,
`OPCUA_ALLOW_NONE_PASSWORD`).

## Stonecrab channel, session, Read and chunk validation (S90–S94)

`interop.sh tests` runs the ignored unit test
`opcua::channel::tests::opcua_interop_peer_answers_hello_and_opens_a_none_channel`.
S91 also runs `opcua::session::tests::opcua_interop_connects_and_closes_with_policy_none`
through the public driver/registry API. `run` and hosted CI
execute it after the in-image checks and PKI step and retain `nextest.txt` beside the
existing image identity/check/server evidence. The script supplies
`STONECRAB_INTEROP_OPEN62541=opcua://127.0.0.1:<port>?security-policy=NONE`.

The test opens and closes a channel, then opens another and hands it to the existing
request lane. A request with no session receives `BadSessionIdInvalid`, proving that the
continued counters reach the server's session check. The peer revised the requested
3600000 ms lifetime to 600000 ms in the local S90 run; the client retained that value.
The session test verifies public anonymous None activation and close. S92 also verifies
Boolean, Int32, Double and String plus an unknown node in one batch, and runs the finite
opcua_read example. The in-image client separately tests the server scaffold's
secure policies and identities.

The S92 filter also selects `opcua::connection::tests::opcua_interop_reads_boolean_int32_double_and_string_with_policy_none`.
`example.txt` records the finite public `opcua_read` example against scalar/Int32.


S94 adds `opcua::lane::tests::opcua_interop_large_array_read_chunks_under_none` to that
exact-count filter. It negotiates 8192-byte send/receive buffers, 24576 body bytes and
four chunks through client Hello, then verifies all 4000 Int32 array elements and a
600-node scalar Read through the private lane. Sequence deltas prove that the response
and request actually span multiple chunks. It closes the session normally. This checks
binary array decoding/reassembly; public array-to-PlcValue mapping remains S95. The
existing server image and test namespace are unchanged.


S95 adds `opcua::connection::tests::opcua_interop_reads_every_builtin_scalar_array_and_matrix_node`.
The original public Read under 8192-byte buffers verified 18 supported built-in scalars,
four arrays, 2D/3D matrices and every element of the 4000/10000-element arrays.
It isolated six unsupported items. S98 added `ByteString` and `LocalizedText`
to the expected values. S119 also expects a custom structure.

S96 adds `opcua::endpoint::tests::opcua_interop_get_endpoints_lists_the_independent_servers_policies`.
An explicit private None-channel discovery probe checks exactly seven EndpointDescriptions:
None, plus each of Basic256Sha256, Aes128_Sha256_RsaOaep and Aes256_Sha256_RsaPss in
Sign and SignAndEncrypt. Each advertises anonymous, username and certificate token policies
and a server certificate (including the None endpoint in this configured peer). This
checks discovery decoding, not certificate trust or native secure-connect behavior.
The runner returns failure immediately for a failed nextest command or example even
when invoked from run_all's shell conditional; it cannot mask a test failure.

S98 adds `opcua::connection::tests::opcua_interop_reads_bytes_localized_text_and_both_timestamps`.
Public Read verifies ByteString's exact 00/01/FE/FF bytes, separate LocalizedText text/locale,
Good item status, and independently present source/server timestamps. At S98 the 32-tag
extended-value test had 28 mapped results and four named deferred-kind errors.
The server namespace and policy-None
connection flow are unchanged. No secure identity, native subscription or custom schema
mapping is claimed by this probe.

S99 enables `OPCUA_ALLOW_NONE_PASSWORD=1` only for the native Stonecrab test server,
which advertises the plain UserName token policy explicitly. The native eight-test suite
also proves opt-in refusal, successful username login, and wrong-password Authentication.
It reads the runtime password from the ignored copied PKI, never from URI text or evidence.
The separate in-image security checks retain their existing settings. `stop` removes the
container and copied host PKI.

S100 adds `writable/Int32Matrix` (2x3) and a ninth native test. The public driver writes
and reads back Boolean, all eight integers, Float/Double, Unicode/NUL String, exact
DateTime and ByteString, character-string forms, TIME, a variable-length Int32 array,
the matrix and a single-element array range. All changes stay in the disposable writable
namespace. Existing readonly nodes, in-image checks and credentials are unchanged.

### S106 secure session gate

The S106 exact-count Stonecrab gate selected 12 tests (14 since S107). Public Basic256Sha256 sessions connect,
read a 10000-item chunked array, write/read back a scalar and close in SIGN and
SIGN_ENCRYPT, with discovery both on and off. Refusal cases cover untrusted and expired
clients, an empty server trust list, untrusted/mismatched/expired server certificates,
and a Basic256Sha256 request to the None-only server (BadSecurityPolicyRejected).
Client certificate refusal is a typed DeviceException carrying the peer status; local
server certificate rejection is Trust.

The main container also runs servers at the base port plus one (empty trust) and plus two
(expired server), and plus three (None-only policy), each published only on loopback. The runtime PKI additionally creates
expired-client and expired-server certificates dated January 2020. The expired client is
on the server trust list to isolate validity rejection. Exported expired client material
and the expired server certificate are listed in PKI_FILES and removed by stop. No keys
enter the image, repository or evidence. RSA2048/8192-byte buffers pass; other RSA boundary
sizes and sequence wrap remain independently UNVERIFIED.

### S107 remaining policies

The S107 gate selected 14 tests. Separate public-driver tests exercise
Aes128_Sha256_RsaOaep and Aes256_Sha256_RsaPss in SIGN and SIGN_ENCRYPT, each with
discovery on/off, the chunked 10000-item read, write/read-back and close. Certificate,
empty-trust and None-only-policy refusal cases run under all three modern policies.
The in-image client self-check also reads using both AES policies in both modes. No
additional PKI exports or peer processes are needed; stop removes the same temporary keys.


### S108 protected identities

The S108 gate selected 17 tests. Public username and X.509 credentials
activate on all three modern policies in SIGN and SIGN_ENCRYPT with discovery on/off.
Wrong passwords and untrusted user certificates return Authentication. Empty Anonymous
and UserName userTokenSignature is accepted; X.509 uses a separate user key/proof.
The AES256/PSS token test caught and corrected the OAEP algorithm URI to
`http://opcfoundation.org/UA/security/rsa-oaep-sha2-256`.

A fifth process at base port plus four disables plain None passwords. Its advertised
protected identities cannot complete with this adapter on None: pinned native
ua_services_session.c selects a session authentication policy only when CreateSession
includes an application certificate, which this adapter sends only on secure channels.
The resulting missing session certificate returns Trust before any password/user proof
is sent. This named native refusal complements deterministic positive protected-None
and substitution/nonce tests; it does not claim native None success. Use a secure
channel for native protected identities. Stop removes this process and the same PKI files.


### S109 renewal and idle recovery

The S109 gate selected exactly 20 tests. New public-driver tests keep one TCP socket
through more than three short lifetimes under each modern SIGN_ENCRYPT policy, and
through repeated None renewals. A counting TCP factory distinguishes renewal from a
hidden reconnect. Reads keep the session active; all operations continue successfully.
Separate None/Basic256Sha256 cases let the channel or session expire while idle, verify
that no connection attempt happens without a call, and then require exactly one fresh
handshake before the next successful read. These use the same five peer processes and
runtime PKI/export/cleanup list. Existing 17 identity/channel/read/write/refusal cases pass.

Deterministic coverage additionally verifies exact 75 percent boundaries, counter and
nonce continuity, token-ID/old-key overlap retirement, refusal/fault/certificate/nonce
failures, dropped/cancelled/concurrent renewal, full-table backpressure, close/recovery
races, metadata cache reset and Unknown without replay for an in-flight write. Native
sequence wrap and forced delayed old-token overlap remain independently UNVERIFIED.

### Typed browse and data change checks

The gate selects exactly 28 tests. S122 adds a trusted control and checks
the same untrusted application against [both peers](../asyncua/README.md).
The S113 public browse case walks the Interop
namespace, verifies typed addresses, access and array dimensions, then reads every
variable through the discovered address. Unsupported wire types return per-item
errors. A separate Objects walk checks truncation under a one-node budget.

The S115 test `opcua_interop_change_of_state_subscription_reports_the_counter`
uses the public driver to request the counter and a missing node in the
same subscription. The missing tag must report BadNodeIdUnknown. Two successive
counter values must increase and carry Good status and both timestamps.
The receiver drives Publish. Closing the connection with the stream active
requests server deletion and ends delivery without an error.

The S116–S117 test `opcua_interop_three_subscriptions_on_distinct_tags_route_correctly`
uses `Connection::subscribe` three times on one anonymous None Session. The test receives the
first values in reverse creation order and checks tag, type, status and timestamps.
It drops the middle stream (`scalar/Int32`) and concurrently receives increasing
`counter` and `ServerStatus.CurrentTime` values past the requested two-second
channel lifetime. Only the receivers drive renewal during that interval.

The test then awaits `unsubscribe_and_wait()` on both survivors. A direct Publish
on the same Session must return `BadNoSubscription` before CloseSession. This checks
that the peer released all three subscriptions, including the dropped stream.

S118 exercises the public `Connection::subscribe` API on two further anonymous
None sessions. `opcua_interop_cyclic_rereports_a_constant_node` requests a
250 ms cycle and receives the same immutable Int32 four times with its original
status and timestamps. `opcua_interop_event_subscription_receives_the_test_event`
selects `Severity` before `Message` on `events/Source`. It checks both fields
in that order on two events, including severity 500, locale `en-US` and increasing
`tick N` messages. Both tests await subscription deletion before closing.

### S119 custom structure reads

The S119 run passed all 26 tests selected at the time against open62541 v1.5.9.
`opcua_interop_reads_the_custom_structure` read `ns=1;s=structure` twice on
one anonymous None session. The driver resolved `Reading` via the type's
`DataTypeDefinition`. Both reads returned an ordered `PlcValue::Struct` with
`Id` 42 (`UInt32`), `Value` 0.25 (`Double`) and `Label` `sample` (`String`),
Good status and both source and server timestamps. The 32-tag batch also
returned this structure alongside 28 other supported values. Only
`ExpandedNodeId`, `DataValue` and `DiagnosticInfo` returned per-item
`Unsupported` errors.

The browse test checks a separate boundary. A variable with a custom type can
report `Unsupported(Operation::Browse)` for its metadata and still provide a
usable address for `Connection::read`. The peer's `Reading` has three required
scalar fields. Scripted tests check the number of metadata requests, the
legacy dictionary fallback and missing definitions. Decoder and dictionary
unit tests exercise optional masks and one-dimensional array members.

### S120 custom structure writes

All 27 selected Rust tests and the native peer check passed locally against
open62541 v1.5.9. In `opcua_interop_custom_structure_write_then_read_round_trips`,
the first public operation on a fresh anonymous None session with
`access=read-write` was a write to both `Reading` nodes. The request supplied
the fields in reverse order. The driver used `DataTypeDefinition`, received
Good for `writable/structure` and rejected `structure` locally with
`AccessDenied`. Readback confirmed that only the writable node changed,
returning `Id` 73, `Value` -3.5 and `Label` `updated 水` in declaration order.
The test restored the original value and verified it with another read.

The in-image C client independently sent the encoded ExtensionObject back
unchanged with `--write-back`. It received Good on `writable/structure` and
BadUserAccessDenied on `structure`. Both reads retained the original binary
encoding ID.

The live structure test covered three required scalar fields. Scripted peers
exercised legacy lookup, optional string presence and lost replies. This run
did not exercise structure writes on protected channels or physical hardware.
