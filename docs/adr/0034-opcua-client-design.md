# 0034: OPC UA client design
## Status
Accepted. The [S123 addendum](#s123-addendum-2026-12-13) records the implemented
scope and evidence. Earlier sections preserve the plans and evidence available
at the time of each decision.

### Original acceptance
Accepted (2026-11-03), slice S97 of docs/POST_ALPHA_PLAN.md. Proposed by S76 on
2026-10-30; acceptance records the maintainer's existing E13/E14/E17/E18/E19/E21/E22
approvals of that date. E14 is confirmed by S80's measurements and the S88 generator
fixes. E15/E16/E20 implementation acceptance remains S101/S103/S122; ADR-0035 stays
Proposed until S101.

Decisions below are the accepted M3 target. S83–S96 implement the address/configuration,
codec, framing, request lane, anonymous None connect/read/close, chunking, value mapping
and endpoint-selection subset. Renewal/reconnect, protected credentials, browse and
native subscriptions remain their owning slices; acceptance does not mark them supported.
S97 changes documentation only. This ADR amends ADR-0013 for codec bounds and ADR-0019
for shipped OPC UA generation, while Modbus keeps ADR-0014's ConnectionGuard.

## Context at proposal (S76)
Upstream's OPC UA driver (Apache PLC4X v1.0.0, commit ea229918) is a hand-written client
around Java classes generated from `opc-manual.mspec`, itself generated from the OPC
Foundation NodeSet (ADR-0019, Context). `Conversation.submit` gives each request a request id
and sequence numbers, encodes and chunks it, sends it at once and matches the response by
request id, so several requests are in flight on one channel (`Conversation.java:369-487`).
Channel renewal runs on a scheduler shared by every connection in the JVM, and each
subscription sends Publish from its own fixed-rate task (`SecureChannel.java:549-577`,
`OpcuaSubscriptionHandle.java:231-286`). There is no reconnect, no session re-activation and
no TransferSubscriptions. The parity record `docs/parity/opcua.md` has 241 rows (203 planned,
38 deferred) after S76; S75 and S76 found the losses a straight port would copy (the
divergence rows `OPCUA-DIV-*`).

The OPC UA binary encoding is little-endian and recursive. A Variant can hold Variants
(type 24) and arrays of them, a DataValue holds a Variant, a DiagnosticInfo holds an inner
DiagnosticInfo, and an ExtensionObject carries a body whose type the server names. Strings,
ByteStrings and arrays are length-prefixed with an `Int32` where -1 means null, distinct
from empty. Every length, count and depth is chosen by the server. Upstream added a nesting
bound after a stack overflow (`VariantNestingTest.java`: 2000, 3000, 4000 and 16000 nested
Variants refused, 32 read; the deepest message in its suites nests 29 contexts) and counts
checked against the remaining input (`VariantArrayCountLimitTest`,
`StructFieldArrayCountTest`).

Stonecrab is one crate (ADR-0018). Transports are deadline-bounded byte pipes with one owner
and no background task (ADR-0014, D15); `FramedTransport` takes `&mut self` for every
operation and `ConnectionGuard` owns it with a single in-flight slot. Codec primitives are
`BoundedReader` and `BoundedWriter`, and `ParseError` has no recursion or count variant yet
(ADR-0013 deferred `RecursionLimit`). The MSpec generator (ADR-0019) is proven on Modbus as a
`cfg(test)` cross-check; S77 to S79 add the constructs OPC UA needs and S80 measures it on the
real model. Subscriptions are polled since S55: a `Subscription`'s `recv` drives its producer
through `SubscriptionSender`, and dropping the sender ends the stream.

## Decision
1. **Feature and version (E17).** One `opcua` Cargo feature, off by default and not part of
   `full`, as `tls` is (ADR-0032). It enables `transport`; S101 adds the cryptography
   dependencies to it as optional ones (E15, ADR-0035). `pub mod opcua` carries
   `doc(cfg(feature = "opcua"))` and the lint promotions of `modbus` (`indexing_slicing`,
   `arithmetic_side_effects`, `as_conversions`). Every M3 change to the public API is additive,
   on a `#[non_exhaustive]` type or as a provided trait method, so the semver job against
   0.3.0 stays green through M3. The release number (0.3.x or 0.4.0) is a separate approval
   when M3 is done, because E12 is used. If S101 measures the CI time of building the
   cryptography for every `opcua` build as unacceptable, an additive `opcua-security` feature
   splits it off (E17 option 3); no other split is planned.
2. **The hybrid codec (E14).** The uniform service-message layer is generated: the request
   and response structures of the services in use, their enumerations, the status-code name
   table and the dispatch of known ExtensionObject bodies, from `opc-manual.mspec`,
   `opc-status.mspec` and `opc-attribute.mspec` vendored verbatim under
   `upstream/mspec/opcua/` (E13). It lives in `crate::opcua::generated`, ships `pub(crate)`
   in the library (not `cfg(test)`, unlike Modbus under ADR-0019 decision 8) and grows per
   slice from about 22 enabled cases (S88) toward the 61-case Java-parity set (S80's count;
   S75 estimated 56). Hand-written
   under `crate::opcua::codec`: the built-ins (String, ByteString, Guid, DateTime,
   StatusCode, NodeId in its six encodings, ExpandedNodeId, QualifiedName, LocalizedText),
   the recursive and open types (Variant, DataValue, DiagnosticInfo, the ExtensionObject
   envelope), and everything outside the message body: framing, chunking and security.
   Because `scripts/coverage-gate.sh` excludes `generated/` from the line floor, the
   generated layer is proven instead by a valid and a negative vector for every enabled case,
   a fuzz target on the known-body dispatch and byte-identical regeneration (`mise run regen`).
   A disabled case is refused with `InvalidDiscriminator`; the ExtensionObject envelope
   preserves its identity and bytes as Raw. A recognized malformed body never falls back
   to Raw, and service callers still reject an unexpected response type. S80 measured the generator gaps; S88 fixed them and shipped the generated
   subset, confirming E14 option 1. The original hand-written fallback was not needed.
   S96 enables 24 cases; remaining services join in their owning slices.
3. **The external-type contract.** The generator's `[external]` table (S79) maps an mspec
   type name to a hand-written Rust type with one fixed shape: a parse function from a
   `BoundedReader` and a depth budget, a serialize function to a `BoundedWriter` with the same
   budget, and an encoded length, each returning `Result<_, ParseError>`. The budget is a
   small `Copy` value passed by value through generated and hand-written code alike, because
   OPC UA recursion runs through both (a generated structure holds a Variant that holds an
   ExtensionObject whose body is generated again). It is spent on entry into every type that
   can contain itself directly or through others (Variant, DataValue, DiagnosticInfo, an
   ExtensionObject body and a generated structure on such a cycle), not on fixed-shape
   structures; at zero the parse fails with `ParseError::RecursionLimit` before reading
   further. The limit is one crate constant, 64 recursive entries unless S86 measures a
   reason to change it: above the 29 contexts of upstream's deepest test message, far below
   the 2000 upstream refuses, and small enough that no input reaches the stack. A missing
   external is a generation error recorded in `MANIFEST.toml`. ADR-0019 decision 5 makes a
   recursive type a generation error "until the first protocol that has one adds a depth
   argument and `ParseError::RecursionLimit`"; this is that protocol, and the S80 addendum to
   ADR-0019 amends decision 5 to match.
4. **Null and empty stay apart.** An array whose count is -1 is `None` and a count of 0 is
   `Some(vec![])`: generated arrays are `Option<Vec<T>>`, and the generator's
   `x == null ? -1 : COUNT(x)` (S78) writes them back the same way. A null String or
   ByteString (-1) is likewise distinct from an empty one in the codec. What a null becomes in
   a `PlcValue` is decided per type in the value mapping (`OPCUA-TYPE-STRING`,
   `OPCUA-TYPE-BYTE-STRING`: a null ByteString is `Null`, an empty one empty `Bytes`); the
   codec never merges the two, so a value read and written back keeps its form.
5. **Codec bounds.** Every server-declared length, count and depth is bounded before
   anything is allocated, through `BoundedReader` and `BoundedWriter` only, little-endian:
   - A String or ByteString length is read with `read_bytes` against the bytes present and
     the frame bound; it is never used to reserve memory.
   - An array count below -1 is no valid encoding and is refused as `MalformedData`. A count
     of fixed-width elements is checked as `count * width` against the remaining input; an
     array of variable elements grows one parsed element at a time, and its count must not
     exceed the remaining bytes (no element encodes in fewer than one byte). Either of these
     two failures is `ParseError::CountLimit`.
   - A Variant's `arrayDimensions` product is computed with checked arithmetic and must equal
     the element count; a mismatch is `MalformedData` and allocates nothing
     (`OPCUA-TYPE-SCALAR-ARRAY`).
   - An ExtensionObject body length is checked against the remaining input and the body is
     parsed inside exactly that many bytes, with trailing bytes refused.
   - The 8-byte message header's size is checked against the negotiated receive buffer and
     `ResourceLimits` before buffering, so a negative or oversized size is a typed error
     (upstream `OpcuaMessageCodec.java:59-64` is unbounded); reassembly is bounded by the
     negotiated maximum message size and chunk count, on receive and on send.
   - The value layer bounds what it builds on top: a `PlcValue::Struct`'s depth and field
     count, the browse walk's nodes, depth and references, the attribute cache and the
     structure-definition cache, each with a named limit.
   `ParseError` gains two variants, additive on the `#[non_exhaustive]` enum (an ADR-0013
   amendment): `RecursionLimit`, carrying the limit that applied, and `CountLimit`, carrying
   the field name, the declared count and the bound that applied. Like the others they carry
   no payload bytes. Both map to `ErrorKind::ResourceLimit`, as `OversizedLength` does: each
   is a bound the reader enforces, not a claim about what the peer meant. Fuzz targets:
   `fuzz_opcua_address`, `fuzz_opcua_connection_string`, `fuzz_opcua_decode`,
   `fuzz_opcua_frame` and `fuzz_opcua_chunk_reassembly`, plus the known-body dispatch.
6. **The pipelined request lane.** OPC UA keeps several requests in flight on one channel,
   and a Publish waits at the server for up to its timeout hint, so a single in-flight slot
   would hold every Read behind it. The OPC UA connection therefore does not use
   `ConnectionGuard`; a private lane in `crate::opcua::lane` owns the
   `FramedTransport` instead. Modbus retains its guard, and the simulator retains its own
   single-flight state.
   - Sending: reserve a pending entry (request id to reply slot) before sending, in a table
     bounded by `ResourceLimits::max_pending_requests`; a full table is `Backpressure`.
     The lane assigns sequence numbers, encodes/chunks and sends under exclusive send
     ownership. Dropping the request releases its entry.
   - Receiving: whichever caller is waiting for a reply reads the next frame for everyone,
     under a receive lock, and hands each reassembled message to the slot its request id
     names. No task is spawned. A reply for an unknown or abandoned request id is discarded
     and counted, never given to another request.
   - Checks per chunk: the sequence number is the previous plus one (the wrap rule stays
     UNVERIFIED until S106 checks it against open62541), and the channel id and token id are
     the channel's (upstream adopts them blindly). A ServiceFault fails its request as
     `DeviceException` with the status code and name; an ERR message fails every pending
     request at once with its status; an ABORT chunk fails its request at once
     (`OPCUA-DIV-ABORT-CHUNK`).
   - Deadlines and cancellation: each request has its own deadline on the injected clock
     (`request-timeout-ms`, the handshake timeout for the handshake steps). On the receive
     side a caller that is dropped or times out abandons its entry; a frame half read stays
     in the `FramedTransport` buffer for the next reader, so cancellation loses no other
     reply. The send side is not cancel-safe (`FramedTransport::send`): a send dropped or
     timed out part way through may leave a prefix of a chunk on the wire, which poisons the
     transport. The lane treats that as a transport loss of the whole channel: every pending
     request fails `Disconnected` (a write in flight is `WriteOutcome::Unknown`) and the next
     operation reopens, as the lifecycle bullet below says.
   - Lifecycle: the lane keeps the `ConnectionState` machine, `ReconnectPolicy` and backoff
     of ADR-0014 and D15, so `watch_state` reads as for any connection. On a transport loss
     every pending request fails `Disconnected` and is never replayed (a write in flight is
     `WriteOutcome::Unknown`); the next operation reopens and repeats the whole handshake
     with a new session (`OPCUA-OP-RECONNECT`).
7. **The caller-driven pump and the subscription end (E19).** Nothing runs between calls.
   Work that upstream schedules is done by the call in progress, on the injected clock:
   - Every operation first does what is due: a channel renewal at 75 percent of the
     effective lifetime, and the session-expiry check that replaces an expired session
     before the request is sent.
   - `Subscription::recv` drives a private session pump (`crate::opcua::pump`; named so that
     it is not confused with ADR-0031's `EventPump`), as a polling subscription's `recv`
     drives its reads since S55. The pump keeps a bounded number of Publish requests
     outstanding through the lane, routes each response by `subscriptionId`
     (`OPCUA-DIV-PUBLISH-ROUTING`), acknowledges only the sequence numbers it received
     (`OPCUA-DIV-PUBLISH-ACK`), re-reports cyclic values on their grid, renews the channel
     when due and delivers into each subscription's bounded queue. One `recv` drives the
     shared pump at a time; the others wait on their own queues. A slow subscriber never
     blocks a Read, because the lane serves both.
   - An idle connection with no caller renews nothing. Its channel or session may expire;
     the next call notices and reconnects. An opt-in owned task for idle renewal, in the style
     of `ConnectionGuard::supervise()`, is a later additive extension (E19 option 2), not part
     of M3.
   - After a transport loss every active native subscription ends: the session drops its
     sender, the consumer receives what is queued and then `None`, and `end_reason()` gives
     the typed `Disconnected`. Nothing is re-created and nothing is transferred; the caller
     subscribes again on the reconnected connection. The maintainer accepted this as SPEC's
     "subscription recovery" (E19); COMPATIBILITY.md says so when the rows land.
   A failed renewal fails the channel (`OPCUA-DIV-RENEWAL-FAILURE`), and a refused monitored
   item is a per-tag entry in `refused()`, not a log line.
8. **The credential channel (E18, E22).** Secrets never travel in the connection string.
   The URI keys `username` and `password` are refused (E22); a user name and password, or an
   X.509 user identity (S99 adds a discriminator to the existing `#[non_exhaustive]`
   `Credentials` struct, preserving its public fields; ADR-0037), reach
   the driver through `ConnectionConfig`, which `DriverRegistry::connect_with(uri, secrets)`
   and a `ConnectionCache` credential provider supply. They never enter `ConnectionUri`, its
   `Debug` output or a cache key. Key and trust material is named by path
   (`tls.keystore`, `tls.trust-store`, `server-certificate-file`) and read once in `connect`
   with a size bound; refusals name the option, never the path or the content, as ADR-0032
   decision 6 does. A password with no user name is `InvalidConfig`
   (`OPCUA-DIV-PASSWORD-WITHOUT-USER`). A secure policy requires `server-certificate-file`
   and opens no NONE channel without it (E21); `tls.verify=false` is accepted only as that
   key and is recorded in diagnostics (E22).
9. **The public value set and API (E18).** Each addition is additive and lands in its own
   slice; the core value additions get their own ADR amending ADR-0006 and ADR-0025
   decision 9 (S98):
   - `PlcValue::Bytes` and `PlcValueType::Bytes`, appended after `List` so the `Ord` order
     holds, and a bounded, ordered-field `PlcValue::Struct`. Guid, NodeId, QualifiedName and
     StatusCode read as `String` (NodeId text parses back as an address); LocalizedText is a
     two-field `Struct`.
   - `ReadItem::server_time`, beside the source time and the quality
     (`OPCUA-DIV-READ-METADATA`).
   - A provided `Connection::browse` returning `Unsupported(Operation::Browse)` by default,
     with `BrowseRequest`, `BrowseResponse` (a per-query outcome, a flat list of items with
     parent indices and a truncated flag) and `BrowseNode`; a flat list is what keeps
     same-name siblings (`OPCUA-DIV-BROWSE-SIBLINGS`).
   - `SubscriptionSender::native`, a per-tag parameter side table on the subscribe request,
     `Subscription::refused()` and `end_reason()`, and new `LossCounters` fields (server
     overflow, sequence gaps, unknown notifications). `Subscription::recv` keeps its
     signature.
   - In `crate::opcua`, the public surface includes `OpcuaDriver`, `OpcuaAddress`, the
     accessor enums `OpcuaIdentifier`, `OpcuaAttribute` and `OpcuaDataType`, and
     `OpcuaAddress::MAX_TEXT_BYTES` (8192), ratified here from S83. Public address parsing
     includes `parse_query`; connection parameters remain private `OpcuaOptions`.
     The lane, codec, generated layer, session pump and security code remain private or
     `pub(crate)`. Later public browse types follow E18 in their owning slices.
10. **Module layout.** `crates/stonecrab/src/opcua.rs` and `src/opcua/`, by the slice that
    adds each file:

    | Path | Contents | Slice |
    | --- | --- | --- |
    | `opcua.rs`, `opcua/driver.rs`, `opcua/connection.rs` | the module root, `OpcuaDriver`, the connection and its capabilities | S83, S91, S123 |
    | `opcua/address.rs` | `OpcuaAddress`, the tag and browse-query grammar | S83 |
    | `opcua/options.rs` | the connection string and the driver-owned options | S84 |
    | `opcua/codec.rs`, `opcua/codec/` | the hand-written built-ins, the recursive types, the depth budget | S85, S86 |
    | `opcua/frame.rs` | the header, the message types and the single-chunk `Framer` | S87 |
    | `opcua/generated.rs`, `opcua/generated/` | the generated service layer and its `MANIFEST.toml` | S88 |
    | `opcua/lane.rs` | the pipelined request lane (decision 6) | S89 |
    | `opcua/channel.rs`, `opcua/session.rs` | the secure channel (Hello, OpenSecureChannel, renewal, close) and the session | S90, S91, S109 |
    | `opcua/value.rs`, `opcua/read.rs`, `opcua/write.rs` | the value mapping, Read and Write | S92, S95, S98, S100 |
    | `opcua/chunk.rs` | chunking, reassembly and the per-policy size table | S94 |
    | `opcua/endpoint.rs` | endpoint selection | S96 |
    | `opcua/identity.rs` | the user identity tokens | S99, S108 |
    | `opcua/crypto.rs`, `opcua/crypto/` | the private backend trait, the policy table, key derivation, symmetric and asymmetric protection | S101, S102, S105 |
    | `opcua/keys.rs`, `opcua/trust.rs` | the client key store and the server-certificate verifiers | S103, S104 |
    | `opcua/browse.rs` | the browse walk and its items | S112, S113 |
    | `opcua/subscription.rs`, `opcua/pump.rs` | native subscriptions and the session pump (decision 7) | S115 to S118 |
    | `opcua/structure.rs` | custom structures | S119, S120 |

    A slice may split a file further and says so in its slice row; it adds no public item
    beyond decision 9 without amending this ADR. `opcua` has a coverage floor of 100 outside
    `generated/`.

## Consequences
- A build without `opcua` gains no OPC UA module or dependency. E18's additive core
  values and provided trait methods remain shared contracts across features; they are
  not gated on a protocol. Existing public variants/methods remain compatible with 0.3.0.
- The generated layer ships in the library for the first time, so regeneration, the vector
  pair per case and the dispatch fuzz target become release gates for `opcua`.
- Reads, writes, browses and Publish share one channel concurrently, bounded by
  `max_pending_requests`, without a background task; a long-polling Publish does not delay a
  Read.
- An idle connection lets its channel and session lapse and pays a full handshake on the next
  call. A caller that needs the session kept warm must call something, until the owned-task
  extension exists.
- A transport loss ends native subscriptions; applications re-subscribe. No notification is
  replayed, and a gap the server reports is counted, not hidden.
- A recursion or count limit fails the one message with `ResourceLimit`; it never panics,
  overflows the stack or allocates by a declared size.
- OPC UA has its own request owner beside `ConnectionGuard`; a fix to one does not reach the
  other, so the shared parts (state machine, backoff, deadlines) stay in the shared types.

## Alternatives considered
- **Hand-write everything (E14 option 2).** The proposal's fallback if S80 found constructs the
  generator cannot emit; it gives up the per-case vectors against the upstream model and
  costs more hand-written code to keep at 100 percent coverage.
- **Generate everything, built-ins and framing included (E14 option 3).** Generator gaps G11
  to G17, roughly four to six more weeks, for types that are few, stable and recursive in
  ways the mspec expresses poorly.
- **Use `ConnectionGuard` with its single in-flight slot.** Every Read would wait behind an
  outstanding Publish; a pipelined mode inside the guard would change the contract every
  other driver relies on.
- **A spawned reader task or scheduler, as upstream.** Ruled out by D15 and ADR-0014; it
  would also make the tests depend on scheduling rather than the injected clock.
- **Re-create subscriptions after a reconnect (E19 option 3).** A Stonecrab extension with
  no upstream counterpart (no TransferSubscriptions upstream) and an in-band contract nobody
  has asked for yet.
- **A global depth limit in `BoundedReader`.** It would count every nested read in every
  protocol; a budget passed through the recursive types bounds only what can recurse.
- **`Vec<T>` with empty for null.** Loses the distinction the wire carries and that a
  write-back must keep.
- **Credentials as URI keys with redaction (E22 option 3, E18 option 3).** Passwords would
  still reach `ConnectionUri`, logs and cache keys.

## Compliance

### At acceptance (S97)
- Implemented through S96: `crates/stonecrab/src/opcua.rs` and `src/opcua/` as in
  decision 10; the opt-in feature (S83), codec bounds (S86), vendored model and generated
  service subset (S88), lane (S89), None channel/session (S90/S91), Read and extended
  values (S92/S95), upstream vectors (S93), chunking (S94), and endpoint selection and
  private GetEndpoints exchange (S96). Evidence is linked in STATUS's slice log.
- Accepted targets remain staged: value/metadata additions S98, credential channel S99,
  secure policies S101–S108, renewal/reconnect S109/S110, browse S111–S113, and native
  subscription/pump contracts S114–S118. Their future-facing text is not runtime evidence.
- Gates: the `opcua` floor of 100 in `scripts/coverage-gate.sh` and the module lists of
  `scripts/lint-attrs.sh` and `mutants.toml` (S83); the `regen` job extended to OPC UA (S88);
  the semver job against 0.3.0 on every slice; Clippy's `disallowed-methods` ban on spawning;
  the fuzz targets of decision 5 in `fuzz-smoke`; the `interop-opcua` job against open62541
  v1.5.9 (S81) and the second peer of E20 (S122).
- `docs/parity/opcua.md` records every row with its planned tests and owning slice; the
  divergence rows `OPCUA-DIV-*` name the slice that implements each difference.
- S97 accepts this ADR, ratifies S83's accessor surface, and reconciles ARCHITECTURE,
  Connection rustdoc, the plan and STATUS with decisions 6–9. It adds no runtime behavior.

## Addendum (S83, 2026-10-30): the address grammar
Slice S83 added the `opcua` feature, `crate::opcua` and `OpcuaAddress` (decisions 1 and 10),
and fixed the points the parity record left to it. The status of this ADR is unchanged.
- **Escapes.** A backslash before `\`, `;`, `[` or `|` makes that character part of a string
  identifier; a backslash before anything else is itself, so identifiers such as `C:\temp`
  read as upstream reads them. An unescaped `|` ends the identifier (and the attribute), so
  the key-value tail needs no `;TYPE` before it. `canonical()` always escapes the four
  characters. A string identifier with an unescaped `|` was valid upstream (upstream reads
  `s=a|b=c` as one identifier) and is not now: when the text after the `|` is a well-formed
  key-value list the address is re-read as the identifier `a` with the field `b=c`, a
  different node from upstream's, and otherwise it is `InvalidAddress`
  (`OPCUA-DIV-ADDRESS-ESCAPES`).
- **Array suffix.** The trailing run of numeric bracket groups of an identifier is the array
  selection and becomes an OPC UA `IndexRange`; other brackets stay in a string identifier,
  as upstream's `ArrayNotationParser.expressionPart` leaves them. Bounds are those of a Java
  `int`, as upstream reads them.
- **Identifier types.** `i` is an unsigned 32-bit number, `g` is 8-4-4-4-12 hexadecimal
  digits kept as the 16 bytes of the binary encoding, `b` is padded standard base64
  (`OPCUA-DIV-BINARY-ID`). The namespace is 0 to 65535 and the `ns=` group is required.
- **Bounds.** An address text, and the canonical text it parses to, is at most 8192 bytes
  and has no control character (the canonical text can be longer than the input, and it
  must parse back); messages echo at most 32 characters. A `b` identifier with non-zero
  bits before its pad is refused, so each byte string has one text.
- **Surface.** `OpcuaAddress`, `OpcuaIdentifier`, `OpcuaAttribute` and `OpcuaDataType` are
  public and the types of its accessors (ratified in decision 9 by S97, together with
  `OpcuaAddress::MAX_TEXT_BYTES`);
  `OpcuaAddress::parse_query` reads a browse query
  (empty and `**` mean `ns=0;i=85`). The driver's `parse_address` over it arrives with
  the connection string (S84) and stays crate-private until S91.

## Addendum (S84, 2026-10-30): the connection string
Slice S84 added the connection string and the driver-owned options (`opcua/options.rs`) and
a crate-private `OpcuaDriver` in `opcua/driver.rs`, whose `parse_config` and `parse_address`
take the parameters and return the result of the `Driver` trait methods, without the
receiver, so that S91, which adds the public driver and the connection, only wraps them (the
inherent and the trait method then share a name). The status of this ADR is unchanged.
- **Keys.** Only `security-policy` and `message-security` are accepted; every other key is
  `InvalidConfig` (D12), including the ones later slices implement (`discovery`, the
  timeouts, `encoding.*`, the browse and subscription bounds, `server-certificate-file`, the
  `tls.*` names), which each slice adds with its behavior. `username` and `password`, the
  framework keys and the legacy `insecure-certificate-verification` get a hint in the error.
- **Port and path.** The port is required (E22). The path is everything after the first `/`
  of the authority, verbatim, and the endpoint URL is `opc.tcp://host:port<path>`, refused
  over 4096 bytes (the Hello field limit; the core grammar's 4096-byte string limit would
  otherwise let a 4098-byte URL through).
- **Policy and mode.** `Basic128Rsa15` and `Basic256` are recognised and refused as
  deprecated (E16), so `SecurityPolicy` has four values. `message-security` is stored as
  configured; a secure policy, the default included, with mode `NONE` is refused, a pair that
  upstream accepts. With policy `NONE` the channel ignores the mode (`OPCUA-MODE-POLICY-NONE`,
  S90).
- **Visibility.** The options, the two enums and the driver are `pub(super)` and carry an
  expected `dead_code` until S91 calls them; S91 removes the expectation. The fuzz workspace
  reaches the parser through `stonecrab::opcua::fuzzing`, a public module that exists only
  under cargo-fuzz's `--cfg fuzzing` (declared in the workspace `unexpected_cfgs`), so no
  public API is added to a normal build and the semver job sees none.
- **Shared code.** The host and port parsing is a copy of the Modbus driver's (the `opcua`
  feature does not enable `modbus`), with a required port and a path; moving both to a shared
  module is a possible later cleanup.

## Addendum (S79, 2026-10-30): the external signature as the generator emits it
Slice S79 added the `[external]` table and the recursion budget to the generator
(ADR-0019, S79 addendum). The status of this ADR is unchanged. Decision 3 stands, with one
amendment, made here because the generator cannot do what the decision's last sentences ask
of it, and two points the decision left open:
- **Who spends the budget.** Decision 3 says the budget is spent on entry into "a generated
  structure on such a cycle" as well as into Variant, DataValue, DiagnosticInfo and an
  ExtensionObject body. The generator cannot see which of its structures are on a cycle, as
  the cycle runs through hand-written types it does not read. It passes the budget on
  unchanged and spends nothing. That is enough: a cycle of generated types alone is still a
  generation error, so every cycle goes through an external type, and the external types
  spend. The hand-written Variant, DataValue, DiagnosticInfo and ExtensionObject envelope
  of S86 each spend one unit on entry, and the constant of 64 counts those entries (a
  Variant that holds an ExtensionObject whose generated body holds a Variant is two, not
  three). S86 measures the constant as decision 3 says.
- **The signature.** Each external type is an inherent `parse(reader: &mut BoundedReader<'_>,
  depth: Depth) -> Result<Self, ParseError>`, `serialize(&self, writer: &mut BoundedWriter,
  depth: Depth) -> Result<(), ParseError>` and `length_in_bytes(&self, depth: Depth) ->
  Result<usize, ParseError>`, the length taking the budget as well because the length of a
  Variant recurses. `Depth` is one `Copy` type that the options name; the generated code
  never looks inside it. The generated functions of every struct and `discriminatedType`
  take the same argument when the protocol has one (`parse(reader, depth, params...)`).
  Nothing else is passed: an external type that stands for an mspec type with parameters
  (`ExtensionObject(bit includeEncodingMask)`) is pinned to literal arguments by its entry,
  so the hand-written envelope is the masked one, and a use with other arguments is a
  generation error. The types derive nothing for the generated code but must be `Debug`,
  `Clone` and `PartialEq`; no generated type derives `Eq` beside externals.
- **Eq and floats.** A Variant holds a float, so the generated structures of the service
  layer are `PartialEq` only.

## Addendum (S85, 2026-10-30): the built-in types
Slice S85 added the hand-written scalar built-ins under `opcua/codec` (decision 2, decision 10),
crate-private and called by nothing until the recursive types (S86) and the generated layer
(S88). The status of this ADR is unchanged, and no public item and no `ParseError` variant is
added.
- **Types.** `UaString` and `UaByteString` (the `Ua` prefix keeps them apart from `String`),
  `Guid`, `DateTime`, `StatusCode`, `NodeId` with `Identifier`, `ExpandedNodeId`,
  `QualifiedName` and `LocalizedText`, each with the three functions of the S79 signature
  (`parse(reader, depth)`, `serialize(&self, writer, depth)`, `length_in_bytes(&self, depth)`).
  Their fields are `pub(in crate::opcua)`: they are plain data and the value layer (S92, S95,
  S98) reads them. The types are `pub(in crate::opcua)` in private modules because the
  workspace denies both `unreachable_pub` and `redundant_pub_crate`.
- **`Depth`.** The signature needs the budget type, so S85 defines `Depth` (one `Copy` value,
  `Depth::new()` full, 64 entries as decision 3 says) and nothing else: the built-ins have a
  fixed shape and ignore it. S86 adds the entry that spends one unit, `RecursionLimit` and the
  recursive types, and may change the representation, as the S79 addendum to ADR-0019 says.
- **Null and empty.** A String or ByteString of length -1 is null and is kept apart from the
  empty one (decision 4). A negative length other than -1 is `InvalidDiscriminator` with the
  field `String length` or `ByteString length` and the magnitude as the value, so it maps to
  `MalformedData` as decision 5 asks, without a new variant. A LocalizedText part that is
  absent (flag clear) is `None` and one that is present and null is `Some` of a null String;
  the same holds for an ExpandedNodeId namespace URI.
- **The length bound.** The signature carries no frame bound, so the codec bounds a String or
  ByteString by the bytes that remain (`read_bytes` fails with `Truncated` before any copy) and
  by one constant, `MAX_STRING_BYTES` of 16 MiB (`OversizedLength`), on read, write and
  `length_in_bytes` alike. The frame, message and chunk bounds of decision 5 stay with the
  framing and chunking slices. 16 MiB is a choice (above the 4 MiB message size most servers
  offer), not a measurement.
- **UTF-8.** A `UaString` holds the bytes it read (`Option<Vec<u8>>`) and `parse` never
  refuses them for being invalid UTF-8; `text()` answers `None` for null, `Some(Ok(&str))`
  for text and `Some(Err(Utf8Error))` for other bytes. A value therefore always writes back to
  the bytes it was read from, and no lossy `U+FFFD` text is made (CODING_STANDARDS 7.8). The
  reason is the per-item rule of `OPCUA-TYPE-STRING`: a String that is refused inside a
  Variant, a BrowseName or a String NodeId would fail the whole response, every item of a
  read included, so the value layer (S92) turns `Some(Err(_))` into the error of that one item
  and the rest of the response is read. (The first draft of S85 refused such bytes in the
  codec; the review found that it contradicted the row, and this is the correction.) Upstream
  decodes UTF-8 strings in `BaseStringEncoding.decodeString` (`new String(bytes, charset)`,
  lossy, `BaseStringEncoding.java:243`), cuts the text at the first NUL character, trims
  trailing spaces and removes U+FEFF (`:244-250`; read in this fix). Stonecrab does none of
  that: the bytes are kept verbatim, as a NUL or a trailing space is legal text on the wire.
  Divergence to record with the value mapping (S92): `OPCUA-TYPE-STRING` text keeps NUL,
  trailing spaces and U+FEFF. A ByteString holds any bytes.
- **Encodings.** A NodeId is read in any of the six encodings and written in the most compact
  one it fits (two-byte for namespace 0 and an identifier up to 255, four-byte up to namespace
  255 and identifier 65535, numeric otherwise), so a value read in a wider encoding than it
  needs is written back narrower and equal; bytes that must be kept verbatim (a signed or
  hashed region) are therefore never re-encoded by the caller. The top two bits of the first
  byte are reserved in a NodeId and the six upper bits of a LocalizedText mask are reserved:
  read and ignored, written as zero, as the generator treats a reserved field (ADR-0019, S79
  addendum). An ExpandedNodeId takes the two bits as the namespace-URI and server-index flags.
- **DateTime.** The codec keeps every `i64` (0 and `i64::MAX` are "not specified" and "end of
  time" in OPC UA, and negative ticks are before 1601). `to_system_time` and
  `from_system_time` compute in `i128` with checked operations and return `None` when the
  platform's `SystemTime` cannot hold the instant or the tick count does not fit an `i64`;
  `from_system_time` truncates to a whole tick towards 1970.
- **Vectors.** `fixtures/opcua/codec` holds 65 byte vectors (`protocol_spec` for the valid
  ones and `adversarial` for the 20 refusals and one String of bytes that are not UTF-8),
  first-party: written from the Part 6 encoding rules by a script that shares no code with
  the decoder, with expected files that name the value, or the `ParseError` variant, and
  `PROVENANCE.toml`. The `source` values are those of
  the loader (the row's `first_party` is not one of them, so the header comment of
  `PROVENANCE.toml` carries the first-party claim; every `license` is `Apache-2.0`). The worked examples of the specification and the revision named in every origin (1.05) are
  written from memory and marked UNVERIFIED there. The fixtures are not packaged. A test that reads them needs the
  `testkit` feature, like the Modbus equivalence tests; the unit tests cover every line
  without it.

Compliance: `crates/stonecrab/src/opcua/codec.rs` and `codec/` (`string.rs`, `guid.rs`,
`date_time.rs`, `status_code.rs`, `node_id.rs`, `name.rs`, and the test-only `support.rs`,
`vectors.rs`, `properties.rs`); tests `opcua_codec_null_string_is_distinct_from_empty`,
`opcua_codec_node_id_four_byte_encoding_round_trips`,
`opcua_codec_expanded_node_id_i321_is_01004101`,
`opcua_codec_date_time_zero_and_max_do_not_overflow`, `opcua_prop_builtin_round_trip` and
`opcua_codec_first_party_vectors_parse_and_reencode`; `mutants.toml` lists the module.

## Addendum (S86, 2026-10-30): the recursive and open types
Slice S86 added the hand-written recursive and open types under `opcua/codec` (decision 2,
decision 3, decision 5), crate-private and called by nothing until the generated service layer
(S88). The status of this ADR is unchanged. The one public change is the two `ParseError`
variants decision 5 names, additive on the `#[non_exhaustive]` enum.
- **`ParseError`.** `CountLimit { field: &'static str, count: usize, max: usize }` and
  `RecursionLimit { limit: u32 }`, with the fields the generator already emits (ADR-0019, S78
  addendum) and the stand-in of its fixtures already defines, so neither the generator nor the
  stand-in changed. `limit` is the number of nested entries that was allowed (64). Both map to
  `ErrorKind::ResourceLimit`, as decision 5 says; the only exhaustive match on `ParseError`
  in the crate, the Modbus framing's `frame_error`, maps both to `FrameError::Malformed`. ADR-0013
  decision 4 is amended in place. Semver against 0.3.0 stays green (default features and
  `--all-features`).
- **`Depth::enter`.** One unit is taken on entry into `Variant`, `DataValue`, `DiagnosticInfo`
  and `ExtensionObject`, in `parse`, `serialize` and `length_in_bytes` alike, before anything is
  read or written; at zero the result is `RecursionLimit { limit: 64 }`. The type that holds
  another passes the reduced budget on, so a `DataValue` that holds a Variant counts two, a
  Variant that holds a Variant two, and a chain of `DiagnosticInfo` inner causes one per link.
  64 is kept (decision 3): 63 holders and a Variant of nothing are read, 64 holders are
  refused (`opcua_codec_variant_nesting_at_the_limit_is_read`), a value built 65 deep is
  neither written nor measured, and 2000, 3000, 4000 and 16000 levels (`VariantNestingTest`)
  are `RecursionLimit` where upstream's unbounded parse ran out of stack. The stack check is
  `opcua_codec_variant_nesting_of_mixed_types_fits_a_small_stack`: Variant and `DataValue`
  alternating, and arrays of one Variant inside arrays of one Variant, each to the full
  budget and one past it on a 2 MiB thread in the test (dev) profile. Measured on one machine
  (macOS, aarch64, rustc 1.99.1, dev profile) with a thread of a chosen size and a 64-entry
  value: Variants and Variant-DataValue pairs parse in 256 KiB, an array chain needs between
  256 and 384 KiB and a chain of `DiagnosticInfo` parses in 384 KiB, so about 5 KiB for the
  deepest level and a margin of five to eight times on 2 MiB. UNVERIFIED on the other targets
  of the CI matrix (x86_64 and aarch64 Linux, armv7, Windows, whose frames and main-thread
  stacks differ); the test itself runs on all of them in the dev profile. The generated
  entries of S88 add frames between two re-entries (ADR-0019, S80 addendum), which this
  measurement does not include, so the constant stays 64 and S88 repeats the test with the
  generated dispatch.
- **Variant.** `Variant { value, dimensions }` with `VariantValue::{Null, Scalar, Array}`;
  `Scalar` and `Array` have one variant for each of the 25 types, so a value read as an array
  of one element is written as one (`OPCUA-DIV-ONE-ELEMENT-ARRAY` needs the flag; the value
  layer of S95 maps it). An array is `Option<Vec<T>>`: -1 is `None`, 0 is `Some(vec![])`. A
  type id above 25 is `InvalidDiscriminator` (field `VariantType`). A Boolean reads any
  non-zero byte as true and writes 1. A Variant of type 0 holds nothing and ignores the array
  flag, as upstream's mspec does; a dimensions flag on it is honoured and the product must
  then be 0. The recursive element types are boxed in `Scalar` (`Box<Variant>`,
  `Box<DataValue>`) and held directly in `Array`.
- **Counts.** An array count is read as an `Int32`, a negative count other than -1 is
  `InvalidDiscriminator` (field `arrayLength`, the magnitude), and a count larger than the
  bytes that remain can hold is `CountLimit` before an element is read: the bytes divided by
  the fewest bytes an element takes (its size for Boolean to Double, DateTime, Guid and
  StatusCode, one for every other type). The elements are pushed one at a time, so the
  reservation is bounded by the elements actually parsed
  (`opcua_codec_variant_array_count_larger_than_the_body_fails_before_allocation`, 2^31 - 1
  refused for all 25 types). That is bounded by the input, but not by it alone: a Variant
  array of Variants takes one byte per null element on the wire and
  `size_of::<Variant>()` of 128 bytes in memory (176 bytes for a `DataValue` that is one byte
  on the wire, 104 for an `ExtensionObject` of at least three), measured on the same machine,
  so an array count equal to the remaining bytes costs about 130 to 180 times the bytes in
  memory. The frame and message bounds of decision 5 (S87, S94) are what limit that product;
  this slice does not add a second one. `read_array` is the shared helper a structure field
  array (the `StructFieldArrayCountTest` shape) uses; S86 tests that shape itself, with the
  four upstream vectors (`opcua_codec_struct_field_array_count_larger_than_the_body_is_refused`).
  Upstream turns a count of -1 into an empty list where `read_array` returns `None`, and the
  value mapping of S119 decides what a null field is.
- **Dimensions.** The product of `arrayDimensions` is computed with `checked_mul` and must
  equal the number of values (0 for nothing and for a null array, 1 for a scalar). A
  mismatch, an empty or null list or a negative dimension is `InvalidDiscriminator` (field
  `arrayDimensions`), an overflowing product is `Overflow`, and a dimension count that the
  remaining bytes cannot hold is `CountLimit` (field `arrayDimensions`). The check also runs
  before `serialize` and `length_in_bytes`, so no inconsistent Variant is written. Both are
  `MalformedData` or `ResourceLimit` as decision 5 asks. A dimension of 0 is accepted with an
  empty array. UNVERIFIED against Part 6: whether a dimensions flag is legal on a scalar or
  null Variant, and whether a dimension may be 0; the codec accepts what is consistent.
- **DataValue.** The mask (value 0x01, status 0x02, source timestamp 0x04, server timestamp
  0x08, source picoseconds 0x10, server picoseconds 0x20) selects the parts, which follow in the
  order value, status, source timestamp, source picoseconds, server timestamp, server
  picoseconds; the two upper bits are read and ignored and written as zero. The picoseconds are
  kept as read and not checked against the 10,000 of a tick.
- **DiagnosticInfo.** Mask bits: symbolic id 0x01, namespace URI 0x02, localized text 0x04,
  locale 0x08, additional info 0x10, inner status code 0x20, inner `DiagnosticInfo` 0x40, bit 7
  reserved. The four indices are `Int32`s kept as read. The wire order is upstream's mspec
  (symbolic id, namespace URI, locale, localized text, additional info, inner status, inner
  info). UNVERIFIED: that the bit order and the field order differ for locale and localized text
  is from the mspec and from memory of Part 6; check the order against open62541 v1.5.9 in the
  interop run of S92 (a swap changes which index is which, not the length).
- **ExtensionObject envelope.** `ExtensionObject { type_id: ExpandedNodeId, body }` with
  `ExtensionBody::{Null, Raw(UaByteString), Xml(UaString)}`: the type id, an encoding byte
  (0, 1 or 2) and for 1 and 2 a length-prefixed body, kept as received (a null body stays null,
  an XML body is not checked for UTF-8). The type id is an `ExpandedNodeId`, as upstream's
  mspec has it, which reads the plain `NodeId` of Part 6 and also a server that sets the flag
  bits. An encoding byte other than 0, 1 and 2 is `InvalidDiscriminator` (field
  `ExtensionObject encoding`): upstream's mspec reads the byte as flags (binary 0x01, XML 0x02,
  a type-id-specified bit 0x04) and ignores the rest, which Stonecrab does not; UNVERIFIED
  that a server never sets them. Upstream reads no XML body (an XML object is a null one and
  the bytes are left in the stream); this envelope reads it. The Known body of a standard type
  is added by S88 as a third variant; a disabled case maps `InvalidDiscriminator` to `Raw`.
  The body length is bounded by `read_bytes` against the bytes that remain and by
  `MAX_STRING_BYTES` before any copy.
- **Fuzz.** `fuzz_opcua_decode` (35 seeds under `fuzz/corpus/fuzz_opcua_decode`, reached through
  `stonecrab::opcua::fuzzing`, which exists only under `--cfg fuzzing`): the first byte picks
  one of the four types and the rest is parsed; what parses must measure as it writes, write
  in no more bytes than were consumed, and parse back to a value that writes the same bytes
  (values are not compared, as a float may be NaN). The known-body dispatch target of decision 5
  waits for S88.
- **Vectors.** The wire vectors are written out in the unit tests (hex from the Part 6 rules,
  not produced by the encoder) rather than as files under `fixtures/opcua/codec`, which stay
  the S85 built-ins; the upstream corpus of S93 will cover these types from outside. This is a
  departure from CODING_STANDARDS 13.6 for this slice, taken because the expected values of
  these types are trees and the fixture loader reads flat ones. Property tests:
  `opcua_prop_recursive_types_round_trip`,
  `opcua_prop_recursive_types_parse_never_panics_and_is_stable` and
  `opcua_prop_recursive_types_survive_a_cut_or_flipped_byte`.
- **Coverage note for later slices.** `scripts/coverage-gate.sh` sums the line counts of the
  function groups that llvm-cov reports, and a group's covered count is the best single
  instantiation's: a generic function or a macro expansion of which no one instantiation
  executes every line counts the lines it misses even if the others execute them. A
  `match` on a type-dependent value with an arm for each case therefore costs a line;
  `read_array` computes the bound in one expression for that reason. The same applies to a
  `matches!` that is never false on a line of its own.

Compliance: `crates/stonecrab/src/codec/error.rs`; `crates/stonecrab/src/opcua/codec.rs`
(`Depth::enter`) and `codec/` (`variant.rs`, `data_value.rs`, `diagnostic_info.rs`,
`extension_object.rs`, and the test-only `support.rs` and `properties.rs`); tests
`opcua_codec_variant_nesting_beyond_the_limit_is_recursion_limit`,
`opcua_codec_variant_array_count_larger_than_the_body_fails_before_allocation`,
`opcua_codec_unknown_extension_object_body_is_kept_raw`,
`opcua_codec_struct_field_array_count_larger_than_the_body_is_refused`,
`opcua_codec_variant_dimensions_inconsistent_with_the_count_are_refused` and
`plc_error_mapping_is_malformed_data_except_the_three_limits`;
`fuzz/fuzz_targets/fuzz_opcua_decode.rs`; `mutants.toml` lists the files.

## Addendum (S87, 2026-10-31): the TCP framing
Slice S87 adds `opcua/frame.rs` (decision 10), crate-private and called by nothing until the
secure channel of S90 (the module carries a `dead_code` expectation, as `codec` does). The
generator is untouched and there is no gen commit. Choices the decisions left open:

- **Bodies.** `Frame { chunk, body }` with `Body::{Hello, Acknowledge, Error, Open, Close,
  Message}`. Hello is the version, `TransportLimits` (receive buffer, send buffer, maximum
  message size, maximum chunk count) and the endpoint URL as a String; Acknowledge the version
  and the limits; Error a `StatusCode` and a String that may be null. OPN is the secure channel
  id, an `AsymmetricHeader` (policy URI String, sender certificate and receiver thumbprint
  `ByteString`s), the `SequenceHeader` and the payload; CLO and MSG are the channel id, the
  token id, the sequence header and the payload. The payload is `Bytes` as received: S88 reads
  it, S94 reassembles it, and the security slices will encrypt and sign around it. The `Debug`
  of the two chunk types shows its length only.
- **The security header.** Part 6 puts the secure channel id in the 12-byte message header and
  the token id (symmetric) or the three fields above (asymmetric) in the security header; the
  mspec instead groups the channel id with the token id. The wire order is the same, so the
  channel id is the first field of an OPN, CLO or MSG body and the symmetric security header
  is the token id alone, 4 bytes, as upstream's `SYMMETRIC_SECURITY_HEADER_SIZE`. For the
  policy None the asymmetric header is the 47-byte URI, a null certificate and a null
  thumbprint: 4 + 47 + 4 + 4 = 59 bytes (`AsymmetricHeader::none()`), upstream's
  `ASYMMETRIC_SECURITY_HEADER_SIZE`; otherwise `12 + URI + certificate + thumbprint`.
  The sequence number and request id are `UInt32`s (the mspec says `int 32`).
- **The size.** The framer is `OpcuaFramer::new(receive_buffer_size, ResourceLimits)`; its
  maximum is the smaller of the two and `Int32::MAX` (a `u32`), so `encode` never writes a
  size that `decode` refuses. One maximum serves both directions: it bounds what is read
  (the client's own receive buffer, sent in Hello) and what is written. S90 must bound sends
  by the server's receive buffer from Acknowledge, which can be smaller, either by building
  the framer from the smaller of the two buffers or by checking the size before `encode`. The header is parsed as soon as 8 bytes are
  buffered. A size below 8 or above `Int32::MAX` is refused by `FrameHeader::parse`
  (`InvalidDiscriminator`, field `message size`, so `FrameError::Malformed`): the Java reader
  takes the field as a signed number, where the upper half is negative. A size over the
  maximum is `FrameError::Oversized` (`ErrorKind::ResourceLimit`), as the `Framer` contract
  and the Modbus framer have it, and the buffer is untouched, so no body is waited for. The
  S87 row of the plan says "`MalformedData`" for a negative or oversized size; this addendum
  reads the oversized half as the trait's `Oversized`, a bound being exceeded and not a claim
  about what the peer meant, as decision 5 says of the other two limit errors. A body that is
  complete but invalid is `Malformed`, and so is a String or `ByteString` length that the
  message does not hold, a length over `MAX_STRING_BYTES` included: the frame is already
  within the limit, so `Oversized` (which names a frame size) would misreport it. `decode`
  maps every codec error of the header and the body to `Malformed`; `frame_error`, which
  turns `OversizedLength` into `Oversized`, serves `encode` only, where the length is the
  value's own. HEL, ACK and ERR must use every byte of their body; OPN, CLO and MSG take the
  rest as the payload.
- **Types and flags.** The type (`HEL`, `ACK`, `ERR`, `OPN`, `CLO`, `MSG`) and the flag (`C`,
  `F`, `A`) are case-sensitive and anything else, RHE included, is refused when the header
  is read, before the size is compared. The flag is not tied to the type: upstream's mspec reads
  it for every type, and UNVERIFIED against Part 6 (which gives `F` for HEL, ACK and ERR) is
  whether a server ever sends another. The framer returns `C` and `A` messages as they are;
  S94 joins and drops them.
- **Encoding.** `encode` measures the frame first (`length_in_bytes`, checked arithmetic),
  refuses a total over the maximum as `Oversized` before writing, writes into a
  `BoundedWriter` of exactly that size and appends it, so a failed encode appends nothing.
- **Fuzz.** `fuzz_opcua_frame` (27 seeds under `fuzz/corpus/fuzz_opcua_frame`, reached through
  `stonecrab::opcua::fuzzing::frame`, which exists only under `--cfg fuzzing`): the first byte
  selects a receive buffer of 65535, 4096, 256 or 24 bytes and the rest is the stream. A
  message that decodes is 8 bytes up to the receive buffer, comes off the front of the buffer,
  and is written back as exactly the bytes it consumed; waiting and an error leave the buffer
  as it was; an `Oversized` names a size over the receive buffer. The chunk reassembly target
  of decision 5 waits for S94.
- **Vectors.** As in the S86 addendum, the wire vectors are written out in the unit tests
  (a Hello and a Message as plain byte arrays; the others assembled from numbers and text),
  not as files under `fixtures/opcua`; the upstream corpus of S93 will cover Hello and
  Acknowledge from outside. Property tests: `opcua_prop_frame_round_trips_and_measures_as_it_is_written`,
  `opcua_prop_frame_decode_never_panics_and_what_it_takes_it_writes_back` and
  `opcua_prop_frame_survives_a_cut_or_flipped_byte`.
- **Coverage note.** A closure that no test runs is a function group of its own with one
  uncovered line, even when it sits on a line that runs, so a `map_err(|error| ...)` on an
  error that cannot occur fails the floor of 100. `encode` therefore maps with `frame_error`,
  a named function that a test calls for each error; the two closures of `decode` both run.

Compliance: `crates/stonecrab/src/opcua/frame.rs` and `frame/properties.rs`;
`crates/stonecrab/src/opcua/fuzzing.rs` (`frame`, `frame_limit`); tests
`opcua_framer_reads_the_eight_byte_header_and_the_body`,
`opcua_framer_rejects_a_size_below_eight`,
`opcua_frame_size_above_the_receive_buffer_fails_before_buffering`,
`opcua_message_type_hel_ack_err_opn_clo_msg_round_trip`,
`opcua_hello_and_acknowledge_round_trip_with_all_limits`,
`opcua_asymmetric_header_is_59_bytes_for_policy_none` and
`opcua_unknown_message_type_is_a_protocol_error`;
`fuzz/fuzz_targets/fuzz_opcua_frame.rs`; `mutants.toml` lists the files.


## S88 implementation sketch (2026-11-02)

Scope: the next service-codec slice of Phase H. Generated request/response bodies use
existing bounded external codecs; the ExtensionObject envelope dispatches recognized
namespace-zero binary bodies and retains unsupported bodies as raw bytes. No connection
or read capability is advertised before S91/S92, and no network task or dependency is added.

Files: vendor the three approved mspec files and their hashes/notices; add the OPC UA
protocol options and generated modules; connect ExtensionObject to the generated dispatch;
add first-party positive/negative vectors, bounded-body and recursive-budget tests,
a fuzz target, and package/parity/status evidence. Reuse the existing bit-run helpers at
the codec layer when generated production code needs them; Modbus and OPC UA share them.
Do not hand-edit generated code or replace the existing scalar codecs.

The generated numeric-enum metadata needs code-to-source-name lookup for diagnostics.
Add a generic enum lookup method with generator fixtures, rather than maintaining a
second status table by hand or special-casing OPC UA in the generator. Its output-version
bump regenerates Modbus metadata too; Modbus wire behavior must remain byte-identical.
The unknown status number stays intact. Decode known bodies inside their declared slice,
refuse trailing bytes and depth exhaustion, and fall back to Raw only when a type is
unsupported, never when a recognized body is malformed. Preserve encoding identity:
only a local namespace-zero numeric id dispatches into the namespace-zero table.

Validation: generated output reproducible twice; one valid and negative vector per
22-case service set; unknown/disabled/custom-body round trips; shared recursion and
bounds on parse/serialize/length; 100% hand-written OPC UA line coverage; full quality,
feature, semver, parity, fuzz, packaging and generator gates. Each source/options change
and generated output gets its own signed-off commit. Future merges preserve individual
commits as requested by the maintainer; this overrides the squash-merge convention.


S88 vector storage follows the S86 convention: independent field constructions in
`opcua/service_tests.rs`, also checked against retained positive/negative hex fixtures
under `fixtures/opcua/services/` with `first_party` provenance. This extends the S86
CODING_STANDARDS 13.6 exception only to those independent construction checks; the
fixtures and fuzzer seeds are retained as ordinary data. Known-body length is computed
by a bounded encoding into a temporary writer (16 MiB maximum), since the service enum
has no generated size function. It cannot allocate from a declared count unchecked;
read, serialize and length share the same 64-entry recursion budget. The enclosing
private codec constructor must pair a Known body with its matching encoding id.

## S89 implementation sketch (2026-11-02)

A private request lane reserves a bounded reply slot, builds the request header from the
injected clock and session token, then sends under a short transport lease. Any waiting
caller can receive for all slots; a newly queued sender interrupts the cancel-safe receive
and takes the lease before another receive begins, so waiting for a response never holds
the send path hostage. The transport trait's single mutable owner prevents independent
send/receive locks; this interruptible lease refines decision 6 without splitting or
changing `Transport` or `FramedTransport`.

New code: `opcua/lane.rs` owns correlation, sequence/channel/token validation, bounded
pending entries and leases. Request guards release entries on completion or drop; an
armed send lease fails the channel on drop because partial sends are unsafe, whereas a
dropped read lease restores the framed transport with its buffered bytes. Existing
`WakerSlots`, `CancellationToken`, `Clock`, bounded codecs and generated services are
reused; no executor, task, dependency, generic lock or alternate transport is introduced.
ServiceFault and ERR preserve the numeric status and known name in a typed error source;
unknown request ids are discarded and counted. IDs never wrap into an outstanding request;
sequence wrap remains unverified pending S106 and exhaustion fails explicitly.

Also touch options/driver parsing for `request-timeout-ms` (30000 by default), parity,
component/status/evidence docs, packaging and focused mutation checks of the pure
validation/correlation paths. The default mutation list keeps excluding I/O code. First-party scripted
responder support belongs under `tests/support/opcua_responder.rs`, shared with private
lane unit tests now and public connection tests in S91. Tests cover out-of-order replies,
simultaneous waiters, sender priority, dropped/cancelled/timed-out receives, partial frames,
partial sends, limits, foreign identifiers, ERR/ServiceFault and fake-clock deadlines.
All existing coverage floors remain unchanged. S90 owns HEL/OPN negotiation; S91 owns
connection lifecycle/reconnect, so S89 adds no public driver or support claim.

The lane needs the effective frame bound before encoding and assigning a sequence number.
Expose `FramedTransport`'s existing minimum-of-framer-and-transport calculation as a
crate-private accessor, used by both its encoder and the lane. This avoids a duplicate
bound or treating a local encoding refusal as an interrupted wire send.

## S90 implementation sketch (2026-11-02)

`opcua/channel.rs` owns the framed transport during HEL/ACK and policy-None OPN Issue,
then either sends CLO without awaiting a response or transfers ownership to the existing
request lane. The lane adopts the OPN request/sequence counters and the server's first
sequence, so the first session request continues the same channel rather than restarting
correlation. No public driver, session, crypto backend, task or dependency is added.

Reuse the generated service bodies, shared request-header/status/encoding functions and
existing framed buffering. Add a crate-private framer replacement method that retains
buffered bytes. The OPC UA framer keeps separate receive/send ceilings, with the trait's
maximum being the larger ceiling; decode/encode each enforce their direction. The lane
also receives the negotiated send ceiling before assigning a sequence number. Existing
symmetric `OpcuaFramer::new` callers retain their behavior.

HEL defaults to protocol 0, buffers 65535 (also capped by ResourceLimits), message size
2097152 and chunk count 64. ACK merges client send with server receive and client receive
with server send, and conservatively takes the smaller nonzero message/chunk bound.
Part 6 sections 7.1.2.3/4 reserve zero-as-unlimited for message size/chunk count; buffers
below 8192 are rejected for this non-ECC channel. A larger server buffer cannot raise
the client's ceiling. Preserve and enforce coalesced buffered bytes after negotiation.

OPN carries Issue, mode None regardless of the configured mode, a null nonce, null
certificate/thumbprint and the current default requested lifetime 3600000 ms. Its response
must match request/handle/policy, protocol, channel/token and nonzero sequence/lifetime;
adopt the exact server token/lifetime/nonce. ERR and ServiceFault keep their typed numeric
status and source name. A secure configured policy is rejected before I/O, never silently
converted to None. Handshake steps share the caller's injected-clock deadline/cancellation;
configuration of handshake/lifetime options stays with S91/S109 as planned.

Tests extend the first-party responder under `tests/support/`, keep the handwritten
coverage floor at 100%, and cover limits, unsigned OPN/CLO fields, counter handoff,
malformed/refused/expired/cancelled handshakes and fire-and-forget close. One ignored
internal interop test exercises HEL/OPN/CLO and the lane handoff against open62541; the
script/CI add an exact-count nextest filter and retain evidence under the existing path.
The independent peer and all controls remain outside the published package. Record the
scope, parity, package list and checks, with signed-off commits and ordinary merges.

The second real caller exposes a module-boundary issue: the lane's pure request-header,
service encode/decode and status-source functions are also used during channel setup.
Move those five functions and the status type into `opcua/service.rs`, updating both
callers and tests and deleting the old definitions. This avoids a channel/lane dependency
cycle and keeps shared pure service work separate from transport ownership. Framer docs
also clarify that a round trip assumes the encoded frame fits the receive ceiling.

S90's assigned receive-buffer row includes its named option, whereas the S94 text groups
all encoding options together. Implement `encoding.receive-buffer-size` here (default
65535, 8192 through Int32::MAX) and use it in HEL; S94 adds the other three options. Extend
the existing connection-string fuzz oracle and seeds with the new accepted key/value,
rather than leaving it inconsistent with the parser. The resource cap still wins.

References: OPC Foundation Part 6 [Hello](https://reference.opcfoundation.org/specs/OPC-10000-6/7.1.2.3)
and [Acknowledge](https://reference.opcfoundation.org/specs/OPC-10000-6/7.1.2.4),
Part 4 [OpenSecureChannel parameters](https://reference.opcfoundation.org/specs/OPC-10000-4/5.6.2.2).

## S91 implementation sketch (2026-11-03)

The public `OpcuaDriver` follows the existing clock/factory injection pattern and returns
an observable connection only after policy-None channel establishment, CreateSession and
anonymous ActivateSession succeed under one connect deadline. A private session owns the
lane and adopted authentication token/revised timeout; CloseSession deletes subscriptions,
then CLO sends without awaiting a reply, with terminal cleanup even on timeout or dropped
close. Reads/writes remain unsupported until their assigned slices, with truthful flags.

Extend the lane's existing exchange with an absolute-deadline entry point for session
handshakes and a fire-and-forget channel close using the same identifier sequence. Reuse
StateCell, CancellationToken, Clock and TransportFactory, without tasks or a new trait.
A connection close guard makes concurrent/dropped closes terminal and wakes observers.
The existing private parser remains the actual shared implementation for Driver and fuzz
callers; remove obsolete module-level dead-code allowances as their callers arrive.

Add handshake-timeout-ms (60000, mapped to Timeouts.connect) and session-timeout-ms
(120000), extend parser fuzz checks, and retain the server's valid revised timeout. Use
a minimal selection of a None/None UA TCP endpoint's advertised anonymous policy; full
discovery, overrides and endpoint diagnostics remain S96. Secure defaults and credentials
are refused before opening TCP rather than silently falling back.

CreateSession requires a fresh 32-byte nonce. Add optional getrandom 0.4 (already resolved
as a dev transitive dependency) under opcua only: std offers no portable cryptographic
random source; transport jitter is explicitly unsuitable. Its safe fill API encapsulates
OS-specific unsafe calls, with no bundled crypto/native build and no default features;
record the audit here and in DEPENDENCY_AUDIT.md. Inject the nonce value at the private
session boundary for deterministic wire tests, without a one-implementation RNG trait.

Touch driver/options/session/connection/lane, Cargo manifests/lock, shared responder/tests,
interop filter, and component/parity/status/evidence documentation. Cover response headers,
rejections, revised timeout validity, endpoint policy selection, cancellation/drop, silent
servers, concurrent/idempotent close and independent open62541 public connect/close. Keep
all existing coverage floors, signed-off incremental commits and ordinary merges.

References: [CreateSession parameters](https://reference.opcfoundation.org/specs/OPC-10000-4/5.7.2.2),
[ActivateSession parameters](https://reference.opcfoundation.org/specs/OPC-10000-4/5.7.3.2),
and [getrandom 0.4 API](https://docs.rs/getrandom/0.4.3/getrandom/).


S91 shrink/review: the private parser entry points are named `configuration`/`address`
to avoid shadowing the public Driver methods; fuzz/tests use these same implementations.
CLO now belongs to the lane for both pre-session tests and activated-session shutdown;
the old Channel.close implementation is removed. A concurrent close also races its wait
against a deadline, so an undriven first future cannot park the second call forever.
The nonce boundary injects bytes directly into session setup; a failed OS fill has no
fallback. None does not consume channel key material; secure key derivation remains S101.

## S92 implementation sketch (2026-11-03)

Connection.read validates the entire batch before I/O, builds one ReadValueId per tag and
sends one Read service (maxAge zero, Both timestamps) through the established session's
lane. A pure opcua/read.rs module converts scalar DataValues and statuses into ordered
ReadItems; a mismatched result count fails the call, while invalid UTF-8, unsupported
values and device statuses remain per-item errors with their exact status attached.

Reuse ReadResponseBuilder, the existing Variant codec and generated Read services.
Add normalized ErrorKind::NotFound, InvalidDataType and AccessDenied to the existing
non-exhaustive enum because the seven assigned OPC UA status mappings need distinctions
that do not exist yet. Unknown statuses remain Internal with the number retained; known
unmapped failures remain DeviceException. Good/Uncertain values retain their exact status;
absent/Null values map to Null. Preserve wire integer widths and float bits. String/XML
preserve NUL, whitespace and BOM; null strings map to Null. Arrays/other built-ins and
explicit type coercions stay with S95/S98. Source time is attached only when supplied and
convertible; extended metadata remains S98. Attribute selection itself works for all ids,
while LocalizedText DisplayName mapping stays S98 as assigned there.

The connection races reads against a close token, rejecting new reads in Closing and
waking pending reads with Disconnected. Session close still uses the live lane for its
protocol goodbye. Ordinary receive cancellation retains buffering; interrupted sends
fail the lane. A narrow crate-private StateCell compare-and-set reuses its existing lock
and wake-outside-lock behavior to prevent a late read failure overwriting Closing/Closed.
Disconnected/failed lanes are terminal until lifecycle/reconnect S110. Read retries obey
the existing bounded RetryPolicy only while the same lane is usable and time remains;
no reconnection, write replay, task, trait, dependency or alternate transport is added.

Touch connection/session/lane/driver, new read.rs and deterministic tests; reuse the
first-party responder for public tests and add tests/opcua_contract.rs. The contract
suite's config rebuild must preserve the already-public Arc driver-options slot; this
fix applies to real OPC UA options, not a test-only bypass. Assert named skips for polling
and write/ping cases that this driver does not support. Add the finite opcua_read example,
run it against open62541 in the existing interop job, expand its exact-count filter, and
update package/parity/status/evidence docs. Remove the read Unsupported stub and obsolete
lane dead-code expectation. Keep 100% handwritten coverage and normal signed-off commits.

References: OPC Foundation Part 4 Read parameters (5.11.2.2 in v1.05.07) and
TimestampsToReturn (7.39): https://reference.opcfoundation.org/specs/OPC-10000-4/7.39.


S92 shrink/review: pure response/count/status assembly stays in opcua/read.rs, leaving
connection.rs to own lifecycle, deadlines, cancellation and bounded read attempts. The
read Unsupported stub is deleted, the lane dead-code expectation removed, and the core
classification variants append to ErrorKind so existing relative ordering is retained.
StateCell.set_if uses its existing mutex and wakes outside it; pending-read close tests
prove a late error cannot overwrite terminal Closed. Full attribute transmission lands
now, but LocalizedText DisplayName conversion remains assigned to S98. The public contract
suite preserves parsed driver options during config rebuilds and reports exactly 23
passes plus 10 named unsupported-operation skips. The finite example runs with the
independent peer, where the existing CI job has a server; the examples task builds it.
No new dependency, public trait, runtime task, reconnect or data-write support is added.


S92 final review: a supplied null (zero) source timestamp must remain absent at the
ReadItem boundary, rather than appear as 1601-01-01. Add the sentinel filter and regression
assertion while leaving actual DateTime value mapping to S95. The mutation campaign also
exposed missing assertions for per-item diagnostic state/category; add both. SourceTimestamp
null semantics: https://reference.opcfoundation.org/specs/OPC-10000-4/7.11.3.

## S93 implementation sketch (2026-11-03)

Retain the two pinned Apache PLC4X XML suites verbatim under fixtures/opcua/upstream,
then independently serialize their annotated XML leaves into eleven raw-value vectors
and twelve driver messages. A test-only adapter under tests/support follows the closest
Modbus suite-adapter precedent and uses existing roxmltree, golden-loader and ring digest
dev dependencies; it calls no Stonecrab encoder when deriving expected bytes. A second
pass decodes/re-encodes those bytes through the private built-ins, framer and generated
service subset. Disabled services must match an exact named refusal list with encoding
ids and owning future slices, which S123 must empty; opaque ExtensionObject preservation
is distinguished from generated semantic support.

The adapter packs sub-byte flags across XML wrappers, writes aligned integer/float leaves
little-endian and copies literal String/ByteString payloads. MessagePDU.totalLength and
PascalString.sLength are implicit in the pinned mspec and are derived from content, not
trusted stale annotations. A prototype independently reproduces all eleven upstream raw
values exactly. Driver XML has three stale totalLength values (ACK 24->28, CreateSession
request 310->293, response 6450->1867), two stale PascalString lengths (78->61,25->14), and
their two stale bitLength annotations (624->488,200->112). Record this exact discrepancy
list and fail on drift; do not edit the originals or feed malformed lengths to production.

Touch opcua.rs only to include the test module; no runtime API, codegen, dependency or
feature change is planned. Add 23 .hex/.expected.json pairs and PROVENANCE.toml using the
existing golden-loader schema. Regeneration compares deterministic output and exact file
sets; an explicit environment variable updates fixtures for deliberate reviewed changes.
Record source path, commit, git blob and SHA-256 in upstream/manifest.toml and provenance;
tests verify retained-file fingerprints offline. The original capture attribution to Milo
stays UNVERIFIED-capture; these are public historical anonymous test exchanges, not proof
of an independently captured wire session. Retain ASF headers, extend root/crate NOTICE,
and verify the archive contains no suites, adapter or fixtures. E13 part B is already
accepted. Keep runtime coverage floors unchanged, frequent signed-off commits and ordinary
merges; update parity/status/evidence and the S123 refusal-list obligation.


S93 equivalence refinement: the upstream Read request encodes namespace-0 numeric NodeId
2258 in seven bytes; the existing S85 codec chooses its equivalent compact four-byte
form. Preserve that runtime behavior and independently derive the expected canonical
frame (131 to 128 bytes), as the first-party codec vectors already do with `reencodes_as`.
Both frames must parse to the same Read target and the canonical result must be idempotent.
The exit check is therefore 15 byte-exact round-trips, one named canonical round-trip and
seven exact disabled-service refusals, rather than a claim that every supported upstream
encoding is preserved. Record OPCUA-DIV-NUMERIC-NODE-ID-ENCODING. The exact envelope
round-trip for encoding id 811 remains explicitly Raw; S116/S123 must add semantic coverage.
The seven refusals belong to Write (S100), MonitoringParameters (S114), and notification /
Publish (S116, with event content S118). Corpus scope, corrections and reproduction are in
fixtures/opcua/UPSTREAM.md. No product behavior was changed to satisfy the corpus.

## S94 implementation sketch (2026-11-03)

Keep TCP frame boundaries in OpcuaFramer; a pure private chunk.rs owns checked payload
capacity, whole-message send preflight and bounded body accumulation. The existing lane
sends all chunks under its transport lease and retains a partial assembly in each pending
request, so receive cancellation restores the transport without losing assembled bytes;
dropping a request releases that assembly, and an interrupted multi-chunk send fails the
lane without replay. The old single-frame send/receive restriction is removed.

Files/concepts: chunk.rs and chunk/tests.rs introduce MessageLimits (size/count), the
policy size data (signature/plain/cipher/padding; only None is active, S101 extends it),
and Assembly (bytes/count). Lane Pending gains its Assembly; the lane checks aggregate
partial bytes against ResourceLimits.max_buffered_bytes before append and frees them on
completion, ABORT, drop and terminal failure. Unknown request ids are sequence-checked
and discarded without allocation. Channel/token/sequence validation precedes every
append or ABORT. No new task, public API, trait or dependency is needed.

options.rs accepts the other three encoding.* options, decimal positive bounded u32;
send/receive buffers keep the non-ECC minimum 8192 and Int32 maximum, max-message-size
and max-chunk-count are positive. Defaults stay 65535/65535/2097152/64. Channel Hello
caps buffers to max_frame_bytes and its message body limit to max_buffered_bytes; ACK
keeps the existing conservative smaller-of-peer/client limits (zero peer limit is
unbounded only up to local limits). Per-message and aggregate reassembly bounds are
separate; the default configured 2 MiB message limit is advertised at the smaller local
receive budget (262144 by default). CLO and OPN remain single-frame protocol messages.

Message body capacity for active None is send_buffer_size minus the 12-byte message
header, 4-byte symmetric security header and 8-byte sequence header. The pure size table
also accounts for cipher/plain blocks, signatures and padding; secure-policy execution
remains unavailable until S101. Before any send, encode under the message bound, check
the total chunk count and reserve enough sequence numbers. Every chunk keeps its request
id, increments sequence, and uses C then F, never A. Chunk size remains independent of
message size. Multi-chunk receives count each C/F and check growth before allocation.
An A chunk parses its UInt32 error and String reason without retaining/echoing the reason,
discards only its request's assembly and delivers the exact status through StatusFault;
it consumes neither message-byte nor chunk-count allowance. Malformed/security/limit
failures remain typed lane failures; ordinary peer ABORT leaves the lane usable.

Sources reviewed 2026-11-03: OPC Foundation online Part 6 (v1.05.07 after the v104 URLs
redirect), 6.7.2.2 (only MSG has C/A, other message types F), 6.7.2.5 (header/block/footer
sizes), 6.7.3 (ABORT body and request-local failure), 7.1.2.3/4 (limits apply to the
unencrypted message body, excluding chunk headers/signatures):
https://reference.opcfoundation.org/specs/OPC-10000-6/6.7.2.2
https://reference.opcfoundation.org/specs/OPC-10000-6/6.7.2.5
https://reference.opcfoundation.org/specs/OPC-10000-6/6.7.3
https://reference.opcfoundation.org/specs/OPC-10000-6/7.1.2
No upstream calculation fixtures or implementation text will be copied.

Tests: boundary/overflow/body arithmetic and exact reassembly; request send preflight
(no bytes/sequence consumed); independent C/F wire bytes, multiple requests and ABORT;
partial cancellation/drop and failure cleanup; configuration prefix/defaults/invalid
values and Hello clamping. Add the planned fuzz target with structured chunk seeds and
budget invariants, and focused chunk mutations. The existing open62541 image already
has large arrays and small-buffer settings; extend its exact-count suite to exercise a
large array through the private lane under 8192-byte chunks (public array mapping is S95).
Run all required coverage floors, full tests/docs/lints, isolated features, regen, fuzz,
semver/dependency checks and reviewed package list; record evidence, then normal signed-off
merge and push. No hardware, crate/tag publication or new crypto stack is involved.


S94 review: aggregate receive growth and per-message growth share one checked byte-budget
function. A small allocation boundary takes a requested additional capacity so a real
TryReserveError can be exercised with usize::MAX without exhausting memory or using an
allocator shim. The initial coverage run found those error closures unexercised; the
refinement tests both arithmetic overflow and allocation failure while preserving partial
bytes. No coverage floor or exclusion changes. Request assemblies live directly in the
existing pending table; aggregate retained length is summed over that bounded table,
avoiding a second map or a redundant counter to synchronize on drop/failure. The named
send parity regression uses a large Read until Write arrives in S100; the same test checks
C/F flags, no ABORT, exact NodeIds, chunk bounds and per-chunk sequences. Secure size rows
and cryptographic transforms remain S101; only policy None is executable here.

## S95 implementation sketch (2026-11-03)

Move pure Variant-to-PlcValue decoding out of read.rs into the planned opcua/value.rs;
read.rs keeps request/status/item assembly and passes the address's data-type suffix to
that decoder. Reuse the existing PlcDate/PlcTimeOfDay/PlcDateTime/PlcSignedDuration types,
address formatter and binary Variant types; remove the old scalar-only decode/text/error
functions rather than add an alternate path. No public variant, dependency, task, codegen
or feature change is needed. A shared private address lookup serves request validation
and response suffix selection. The existing read mutation scope gains value.rs.

Arrays of mapped kinds become Lists (one element remains a List), null arrays become
Null and empty arrays empty Lists. Array dimensions are checked against materialized
count before mapping or allocating containers; use row-major nested Lists. Cap rank at
Depth::LIMIT (64) and total materialized values plus List containers at 1048576. This
separate value-node bound prevents zero-length axes or long singleton-axis chains from
amplifying tiny wire arrays into huge trees, and is enforced before container allocation.
Build iteratively from the innermost axis, moving elements without cloning. Inconsistent
or negative dimensions are per-item MalformedData, excessive rank/nodes ResourceLimit;
unsupported kinds remain named per-item Unsupported even for null/empty typed arrays.
No flattening or scalar collapse loses declared valid shape.

Map DateTime ticks directly with i128 arithmetic into the UTC calendar representation,
independent of SystemTime/platform range, preserving all 100 ns ticks, including zero
(1601 epoch), negative ticks and i64::MAX. The source-timestamp null sentinel remains
unchanged. Guid uses the existing canonical mixed-endian address formatter; add only a
private typed-node rendering entry point in address.rs so NodeId text reuses the same
escaping/base64/length/control validation and parses back through S83. Invalid UTF-8 and
unrepresentable node text fail only the item. QualifiedName uses ns=<n>;s=<name>; null name
maps Null. StatusCode uses the symbolic name (or unknown) plus full numeric hex code.
ByteString/LocalizedText remain S98; ExpandedNodeId, DataValue, Variant, DiagnosticInfo
and ExtensionObject/structure mapping remain explicitly Unsupported here.

Apply only the eight planned temporal suffixes, per leaf. Null and already temporal
values remain unchanged; other suffixes retain the actual server type. Require exact
integer counts via the existing lossless as_i64 contract, refusing floats, booleans,
text and unsigned values beyond i64::MAX rather than truncating/wrapping Java getLong.
Checked ranges/overflow become per-item InvalidDataType. Record this checked-override
divergence and the DateTime sub-millisecond precision difference in parity.

Pinned-source review at ea229918f5d07700e04d7d69ab1645da679cb700:
OpcuaConnection.java variantToPlcValue/applyTypeOverride/getDateTime and the SPI calendar
constructors establish TIME milliseconds, LTIME nanoseconds, DATE days since 1990,
LDATE seconds since 1990 (date only), TIME_OF_DAY and LTIME_OF_DAY milliseconds since
midnight, DATE_AND_TIME seconds since 1990, LDATE_AND_TIME milliseconds since 1990.
1990 is 7305 days after Unix epoch. LTIME_OF_DAY's millisecond unit follows the actual
pinned constructor, not an inference from its name. Direct DateTime keeps 100 ns where
upstream getDateTime divides into milliseconds. Source reference:
https://github.com/apache/plc4x/blob/ea229918f5d07700e04d7d69ab1645da679cb700/plc4j/drivers/opcua/src/main/java/org/apache/plc4x/java/opcua/OpcuaConnection.java

Tests cover each mapped scalar/array kind and integer/float bits, null/empty/one-element
shapes, 2D/3D matrices, hostile/zero axes and rank/node bounds, UTC epoch/tick boundaries,
GUID zero padding/mixed layout, all NodeId forms and escaping, exact status/name strings,
all eight suffix units/epochs/negative/failure cases and item isolation. Adapt the six
OpcuaVariantToPlcValueTest cases; map StaticHelperTest's codec-only namespace/discriminator
cases to existing codec coverage and fill any gaps without changing their dispatch.
Add a public open62541 all-scalar/array/matrix test with named S98/unmapped refusals and
extend the exact-count CI filter. Extend the current decode fuzz entry/target to exercise
value mapping rather than create a new harness/dependency. Run full checks/coverage,
isolated features, relevant mutations, fuzz, semver, regeneration, dependency/package
gates and independent peer tests; record self-review/evidence then normal signed-off
merge and push. No hardware or crate/tag publication.

S95 pre-implementation bound refinement: share the 1048576-node budget across all items
of one Read response, charging only successful mappings. A null/empty matrix may create
at most 64 List containers; this prevents nonzero outer axes with a zero inner extent
from allocating huge empty trees. Positive shapes retain every singleton axis and use
the same response-wide node bound. The decoder takes the remaining node count from its
real caller rather than exposing a public option or adding a policy object.

S95 review: the six upstream Variant mapping cases are covered with typed Rust values;
StaticHelperTest's namespace/URI/nonnumeric-discriminator cases exercise actual existing
ExtensionObject body dispatch (compact numeric forms remain in the built-in vector tests;
a missing ExpandedNodeId is not representable in the Rust envelope). No Java sources were
vendored. Invalid array element/override regressions verify the shared budget is unchanged
on failed mappings. The first line report flagged only the closing line of the multiline
DateTime calendar expression; naming its Unix-nanosecond intermediate made the conversion
clearer. All i64 tick extrema and checked calendar-override failures already have explicit
regressions. Full coverage then reaches 100 with unchanged floors/exclusions.

S95 final review also caught the Good absent-value path still constructing Null outside
the new shared budget. Route both absent and explicit Null through the same decoder;
a regression checks exact depletion and resource refusal for both forms, while Bad status
still wins without charging a mapped value. This changes no null-value representation.

## S96 implementation sketch — discovery primitives and endpoint selection

GetEndpoints uses the existing generated service codec and serialized lane; a pure
selector consumes advertised endpoints plus validated options and returns borrowed
endpoint/token descriptions. Session activation replaces its local anonymous-policy
search with this selector; secure-connect discovery remains S106 and None connect
continues to use CreateSession's endpoint list.

- Extend `protocols/opcua.toml` with request 428 and response 431, regenerate in a
  separate `gen:` commit, and extend independent service vectors/fuzz seeds.
- `opcua/endpoint.rs` owns the selector and the thin GetEndpoints exchange. Reuse the
  existing authority parser and lane deadline, status and response-handle checks;
  add no dependency, executor, public credential variant or public discovery API.
  The exchange is a private building block exercised by deterministic and independent
  peer tests; its production caller arrives in S106.
- Match parsed host (case-insensitive DNS, normalized IPv6), numeric port and exact
  path, plus exact policy URI, effective mode and TCP transport profile. Overrides
  add an alternative host/port match, retaining the original match, as at the pinned
  PLC4X commit. Rank compatible endpoint/token pairs by security level then advertised
  token protection (null/empty token policy inherits channel policy); later equal
  candidates win. Token compatibility uses the generated token type, without adding
  certificate credentials ahead of S99. Preserve the existing nonempty policy-ID
  requirement for activation.
- Add validated `discovery` (default true), `endpoint-host`, `endpoint-port`, and
  syntactic `server-certificate-file` options. Discovery off with a secure policy
  requires a nonempty certificate path; loading/trust validation remains S103/S104.
  Secure policies still fail before transport I/O. Options never cause discovery on
  a None connection or insecure discovery for secure-connect.
- Selection errors list at most 16 safe advertised endpoint URLs and name the two
  override options. Reject credential-bearing, query/fragment, malformed and control
  URLs for matching; diagnostic rendering substitutes a fixed placeholder for them
  and bounds each URL to 256 characters. Selection success is recorded as a sanitized
  URL in connection Debug, without widening core Diagnostics or logging token IDs.
- Tests port EndpointSelectionTest behavior from PLC4X
  ea229918f5d07700e04d7d69ab1645da679cb700; cover URL boundaries, overrides, token types,
  mode/policy isolation, ranking, malformed input, redaction, service refusals, default
  and invalid configuration, activation using the selected policy, and an explicit
  GetEndpoints probe against pinned open62541. Keep coverage floors unchanged.

Reference checks: OPC Foundation Part 4 sections
[5.5.4](https://reference.opcfoundation.org/specs/OPC-10000-4/5.5.4) and
[7.41](https://reference.opcfoundation.org/specs/OPC-10000-4/7.41) describe the null
GetEndpoints authentication token, empty transport-profile filter, and token-policy
inheritance. Ranking is an advertised preference, not proof of server identity.

## S97 acceptance plan (2026-11-03)

Ratify the existing E13/E14/E17/E18/E19/E21/E22 outcomes and the S83 address accessor
surface, then reconcile the architecture and Connection rustdoc with decisions 6–9.
This slice changes documentation only: current S96 behavior stays distinct from the
accepted S109–S118 renewal, reconnect and native-subscription contracts.

Update this ADR's status/compliance, the plan's outcome and slice tables, STATUS's
maintainer decisions/handoff, both README support descriptions, ARCHITECTURE's module,
trait, value, lifecycle, connect/reconnect and feature descriptions, and Connection's
in-flight-state wording. The private OPC UA session pump is `opcua::pump`, separate
from ADR-0031's public batch-reading EventPump. E15/E16/E20 implementation acceptance
remains S101/S103/S122. Validate doc-only changes, table/link consistency, parity and
attribute checks, strict Clippy/rustdoc, doctests and the existing full suite. Runtime
coverage evidence remains S96's; add no behavioral tests or new capability claims.

## S97 acceptance record (2026-11-03)

The plan above was executed. Decisions 7–9 preserve the caller-driven session pump,
queued events followed by None and typed Disconnected on transport loss, the separate
credential channel and additive public values/APIs. An idle OPC UA connection renews
nothing; automatic re-creation, Republish and TransferSubscriptions are outside M3.
The private `opcua::pump` serves one session's protocol work; ADR-0031's public EventPump
reads named batches on connections or cache leases and is unrelated. S109/S110/S114–S118
implement the accepted lifecycle, with parity evidence required before support claims.
E13's redistribution approval and E14's generator evidence are recorded in the plan's
outcome table and STATUS, alongside E17/E18/E19/E21/E22. Acceptance authorizes no release.

## S98 implementation (2026-11-03)

ADR-0036 implements the approved core Bytes/Struct and server_time additions. PlcStruct
is the public immutable wrapper that enforces Struct construction limits; its fields/get/
into_fields accessors and fixed limits are part of decision 9's bounded structure surface.
LocalizedText uses text then locale fields, preserving null/empty parts without concatenation;
ByteString uses Bytes. Bad status keeps the existing item failure precedence per OPC UA
Part 4, with status and both timestamps retained on the failure. Good/Uncertain decoded
values retain the same metadata. Core and per-response node/depth bounds are independently
enforced. Custom structure mapping remains S119/S120; credentials remain S99/S108.

## S99 implementation (2026-11-03)

[ADR-0037](0037-credential-channel-and-plain-opcua-identity.md) records the concrete
credential representation and channel. Published Credentials is a non-exhaustive struct;
additive CredentialIdentity/X509 paths preserve its existing field access. Registry and
cache pass secrets separately; URI credential keys stay rejected. Username activation on
None requires explicit opt-in, exact token compatibility and effective token policy None,
with a static warning and no weaker-policy fallback. Activation authentication statuses
retain their device source. Certificate loading/trust and protected identity activation
remain S103/S104/S108. [S99 evidence](../evidence/opcua-s99.md) records validation.

## S100 implementation (2026-11-03)

[ADR-0038](0038-staged-opcua-writes.md) records staged writes and per-request delivery
tracking. Session metadata is bounded and reused only in that session; type precedence,
range/List hints, exact conversions and native open62541 round-trips are implemented.
Core exact hint validation remains intact; owned requests now discard invalid deep Lists
iteratively. Write retries are absent. Custom definitions/writes remain S119/S120 and
secure policy execution remains S101 onward. [S100 evidence](../evidence/opcua-s100.md).

## S123 addendum (2026-12-13)

The [implemented client](../ARCHITECTURE.md#52-opc-ua-client-and-m3-lifecycle)
uses the AWS-LC backend accepted in [S101](0035-opcua-cryptography.md).
The driver and connection share one capability value for read, write, typed
browse and native subscriptions. Ping and device discovery remain unsupported.
Secure endpoint selection uses the provisioned certificate and the secure
channel. The `opcua` feature stays outside `default` and `full`. A release
requires fresh approval.

The [S123 codec checks](../evidence/opcua-s123.md) cover all 14 Java-parity
requests and 13 responses. `CloseSecureChannel` is one way. The S93 corpus
now has zero service refusals. Of 23 vectors, 22 reproduce the original
bytes and one Read uses the documented compact encoding of NodeId 2258.
Encoding ID 811 now decodes as `DataChangeNotification`. Tests check the
client handle, Int32 value, source and server timestamps and empty diagnostics.

E19 defines subscription recovery as a typed end followed by caller
re-subscription. Callers drive renewal and Publish. After a lost transport
the receiver drains its queue and reports `Disconnected` through `end_reason()`.
[S121](../evidence/opcua-s121.md) verified this sequence, a new subscription
and the absence of write replay against open62541 behind Toxiproxy.

[E20](0058-opcua-second-peer.md) adds asyncua 2.1.0 as a separate, hash-pinned
test process. [S122](../evidence/opcua-s122.md) ran 12 shared client tests
against it and open62541 v1.5.9. The [S123 contract runs](../evidence/opcua-s123.md)
used anonymous None sessions on both peers. Each passed 16 applicable cases
out of 35. The 19 named skips comprise 11 inapplicable cases and eight fault
cases covered by the scripted responder. This is software interoperability
evidence only.
