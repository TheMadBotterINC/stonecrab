# Stonecrab
**Apache PLC4X, carcinized.** An independent native Rust port, built for sensor acquisition first.
Copyright 2026 The Mad Botter INC and the Stonecrab contributors. Apache-2.0.

```
            _ _ _ _
   \\     /  (o) (o)  \     //
    \\___|     ____     |___//
         |  \________/  |
         '-.__      __.-'
            _/ \  / \_
           (_)  \/  (_)
```

Stonecrab reads values from industrial equipment, such as sensors and controllers that
speak Modbus, and hands them to your program as plain, checked numbers. It is one package
with one version, `stonecrab`, written in Rust. Today it can read coils, discrete inputs,
holding registers and input registers from a Modbus server (over TCP, UDP, TLS, RTU or
ASCII), turn the raw values into scaled sensor measurements that carry a quality grade,
using declarative profiles, write coils and holding registers when a connection is granted
write access, and run the same code against a built-in simulator with no network and no
hardware. It has been checked against independent Modbus servers (pymodbus 3.8.6,
libmodbus 3.1.11 and diagslave 3.6) and has never touched a physical device. **It is alpha
software and is not for production use yet**. Modbus and the simulator use polling.
The opt-in OPC UA driver in this checkout reads and writes scalar custom
structures and supports native change-of-state, cyclic and event subscriptions.
Device discovery remains unsupported. Hosted
runs tested Modbus RTU and ASCII against diagslave 3.6 through a TCP gateway
and a pseudo-terminal pair. Physical serial devices and electrical lines remain
unverified. The APIs may change before 1.0.

## Add it
```sh
cargo add stonecrab
```
That one line gives you the simulator, the Modbus drivers (TCP, UDP, RTU and ASCII) and
the sensor profiles. TLS and the board adapters use the opt-in `tls` and `boards` features.
**OPC UA requires this checkout.** Its opt-in `opcua` feature is absent from the
`v0.3.0` tag and from both the default and `full` feature sets. `stonecrab` 0.3.0 is published on crates.io (2026-10-29), so
it fetches 0.3.0; the alpha, 0.2.0 (2026-10-27), and the specification-stage placeholder
0.1.0 stay listed as old versions. Releases are tagged `v<version>` from `v0.3.0` on; 0.2.0
has no tag, and there is no GitHub release.

Programmers use it through one object-safe boundary (`DriverRegistry`, `Driver`,
`Connection`): register a driver, connect with a connection string such as
`modbus-tcp://192.0.2.10:502` or `sim://bench`, and read.

### Features
Everything is in the one crate; the features only decide what is compiled in.

| Feature | What you get | On by default |
| --- | --- | --- |
| `sim` | `stonecrab::sim`, the in-process simulator | yes |
| `modbus` | `stonecrab::modbus`, the Modbus TCP (over TCP, UDP and, with `tls`, TLS), RTU and ASCII drivers (reads and writes); brings in Tokio and the serial transport | yes |
| `sensors` | `stonecrab::sensors`, declarative sensor profiles and the TOML loader | yes |
| `transport` | `stonecrab::transport`, deadline-bounded transports; the only thing that needs Tokio, and on whenever `modbus` is | no |
| `serial` | the serial transport in `stonecrab::transport` (`SerialFactory`, one worker thread per port); on whenever `modbus` is | no |
| `tls` | the TLS transport in `stonecrab::transport` (`TlsFactory`: rustls with the ring provider, TLS 1.3 and 1.2, trust anchors you give) and `modbus-tcp:tls`; brings in `transport`, rustls and ring, which needs a C compiler | no |
| `opcua` | `stonecrab::opcua` provides `OpcuaDriver` for secure or explicit None sessions, reads and opt-in writes of scalars, arrays, matrices and scalar custom structures, browse and native subscriptions. It uses `transport`, OS nonce generation and a bounded XML parser for legacy dictionaries. | no |
| `boards` | `stonecrab::boards`, direct board adapters: the MAX31855 thermocouple converter over an `SpiBus` and the ADXL345 accelerometer over an `I2cBus`; needs `sensors`, no Tokio | no |
| `adapters-linux` | `LinuxSpiDev`, which reads a `/dev/spidev` node on a worker thread; brings in `boards` and `transport` | no |
| `testkit` | `stonecrab::testkit`, fakes and the driver contract suite for tests; not for applications | no |

`default-features = false` gives the small core with no Tokio and no network code, for a
constrained target; then pick the features you need. The crate README,
[`crates/stonecrab/README.md`](crates/stonecrab/README.md), has the module map.

## Capability matrix

With the `opcua` feature, `Driver::capabilities()` and
`Connection::capabilities()` report the same operations.

| Driver | Read | Write | Subscribe | Browse | Ping | Discover |
| --- | --- | --- | --- | --- | --- | --- |
| OPC UA | yes | yes | Native | yes | no | no |

OPC UA connections default to read-only. Set `access=read-write` to allow
writes. The `discovery` option controls endpoint selection during secure
connection setup. It cannot locate devices on the network.

OPC UA supports bounded hierarchical browsing, variable types, access flags and
subtree filtering ([ADR-0051](docs/adr/0051-opcua-typed-browse.md)). Modbus and
the simulator retain the unsupported default for browse.

Use `Connection::read` for a [custom OPC UA structure](crates/stonecrab/docs/components/opcua.md#custom-structure-reads).
A scalar binary value returns a `PlcValue::Struct` with fields in declaration
order. If the server supplies no matching definition, the result preserves
the encoding ID and body in the fields `typeId` and `body`.

To [write a custom structure](crates/stonecrab/docs/components/opcua.md#custom-structure-writes),
enable `access=read-write` and supply the complete value as a `PlcValue::Struct`.
Use the variable address without a type suffix or index range. The driver
requires a matching definition and checks the fields before sending the write.

Call `Connection::subscribe` on an OPC UA connection to
[receive changes](crates/stonecrab/docs/components/opcua.md#native-change-of-state-subscriptions),
[repeat the latest samples on a timer](crates/stonecrab/docs/components/opcua.md#native-cyclic-subscriptions)
or [select event fields](crates/stonecrab/docs/components/opcua.md#native-event-subscriptions).
Check `refused()` for individual setup errors. Calling `recv()` drives delivery
and channel renewal. Subscribe again after a disconnect.

Support levels use only the labels of the project's hardware-evidence policy
([`docs/SPEC.md`](docs/SPEC.md)): `build-tested`, `simulator-tested`,
`interoperability-tested` and `hardware-verified`, plus `planned` and `not supported`.
`interoperability-tested` means a run against an independent implementation (here
open62541 v1.5.9 and asyncua 2.1.0 for OPC UA, pymodbus 3.8.6 in the `interop` CI job,
and libmodbus 3.1.11 in `interop-libmodbus` for
the rows that say so; the `interop-toxiproxy` job adds fault injection against both and
changes no level). Nothing is `hardware-verified`.

| Protocol | Operation | Support level | Evidence |
| --- | --- | --- | --- |
| Modbus TCP | connect, close, connection state | interoperability-tested | `interop` job; parity row `MB-TCP-CONNECT` |
| Modbus TCP | read coils (FC01) as `BOOL` | interoperability-tested | `MB-TCP-READ-COIL`; `interop_reads_coils_1_to_10` |
| Modbus TCP | read discrete inputs (FC02) as `BOOL` | interoperability-tested | `MB-TCP-READ-DI`; `interop_reads_discrete_inputs_1_to_10` |
| Modbus TCP | read holding registers (FC03) as the 15 numeric and bit types | interoperability-tested | `MB-TCP-READ-HR`; `interop_reads_all_fifteen_holding_register_types` |
| Modbus TCP | read input registers (FC04) as the 15 numeric and bit types | interoperability-tested | `MB-TCP-READ-IR`; `interop_reads_input_registers_1_to_7` |
| Modbus TCP | batched reads with split disclosure (`split_into`) | interoperability-tested | `MB-READ-MERGE`; `interop_split_batch_discloses_chunks` |
| Modbus TCP | reconnect, read retry, cancellation, timeout, late-reply discard, resync | simulator-tested | `FakeTransport` and fake clock; `MB-READ-RECONNECT`, `MB-READ-TIMEOUT`, `MB-READ-RETRY` |
| Modbus TCP | write coils (FC15) and holding registers (FC06, FC16), refused unless the connection says `access=read-write`; a write that gets no answer is `Unknown` and is never replayed | interoperability-tested (happy and exception paths; `Unknown` and the halt are simulator-tested) | `MB-TCP-WRITE`; `interop_writes_a_holding_register_and_a_coil_and_reads_them_back`, `interop_writes_multi_register_types_in_the_documented_word_layouts` |
| Modbus TCP | subscriptions by polling: cyclic and change-of-state, event refused (as upstream's polling emulation) | simulator-tested | `MB-TCP-SUBSCRIBE`; fake transport and fake clock, the six subscription contract cases |
| Modbus TCP | ping (one read of the configured `ping-address`) | interoperability-tested | `MB-TCP-PING`; `interop_ping_reads_each_configured_area_and_succeeds`, `interop_ping_of_an_address_the_server_refuses_still_answers` |
| Modbus TCP | browse, discover | not supported | `MB-TCP-BROWSE`, `MB-TCP-DISCOVER` (deferred) |
| Modbus TCP | over UDP (`modbus-tcp:udp://host[:port]`, default port 502): reads, writes and ping, a lost, delayed, duplicated or reordered reply ending in `Timeout` or discarded by transaction id | interoperability-tested (job `interop-udp`, run 40830080420, 6 of 6); simulator-tested on loopback UDP | `MB-TCP-TRANSPORTS-UDP`, `UTR-UDP`; diagslave 3.6 with `tc netem` (job `interop-udp`, first hosted run 40830080420, 6 of 6 on 2026-10-29), `interop_udp_netem_reordered_replies_never_answer_the_wrong_request`; ADR-0027 |
| Modbus TCP | over TLS (`modbus-tcp:tls://host[:port]?tls.trust-store=ca.pem[&tls.keystore=client.pem]`, default port 802, feature `tls`): reads, writes and ping over TLS 1.3 or 1.2, the server verified against the given authorities and its host name, mutual TLS with a client certificate | interoperability-tested (job `interop-tls`, pymodbus 3.8.6 with mutual TLS, 3 of 3 locally and in its first hosted run, 40880582023, on 2026-10-29) | `MB-TCP-TRANSPORTS-TLS`, `UTR-TLS`, `UTR-TLS-TRUST`; `interop_tls_reads_writes_and_pings_over_mutual_tls`; ADR-0032 |
| Modbus TCP | TLS-PSK | not supported | `MB-TCP-TRANSPORTS-TLS-PSK` (deferred: rustls has no external pre-shared keys); the parser rejects it |
| Modbus TCP | array selections `[i]`, `[lo..hi]`, `;base`: a range read and written as one `PlcValue::List`, on the extended registers too | simulator-tested | `MB-ADDR-SELECTION`; fake transport, including the upstream array read and write exchanges |
| Modbus TCP | extended registers (FC20 read, FC21 write) | simulator-tested | `MB-ADDR-EXTENDED`, `MB-LIMIT-EXT`; fake transport and the first-party responder (no interop peer serves FC20 or FC21) |
| Modbus TCP | text: `CHAR`, `WCHAR`, `STRING(n)`, `WSTRING(n)` read and written as `PlcValue::Char` and `PlcValue::String`; bytes that are not UTF-8 or UTF-16 are an item error | simulator-tested (the pymodbus interop test passed locally, S49) | `MB-TYPE-CHAR` to `MB-TYPE-WSTRING`, ADR-0025; `interop_reads_and_writes_text_registers` |
| Modbus TCP | calendar types | not supported | `MB-TYPE-TIME` (rejected with typed errors) |
| Modbus RTU | read, write and ping over RTU framing (CRC-16) on a serial-to-IP gateway (`modbus-rtu:tcp://`) or a serial port (`modbus-rtu:///dev/ttyUSB0`): every area, writes read back, a range selection, frames of 255 bytes, an exception, a unit the slave does not serve | interoperability-tested (jobs `interop-rtu`, diagslave 3.6 as `-m enc -a 1`, and `interop-rtu-pty`, as `-m rtu -a 1` on a serial device behind socat; 9 of 9 each locally and in their first hosted runs, 40838776577 and 40843548924, on 2026-10-29; and through the driver's own serial port, job `interop-serial-port`, diagslave 3.6 and socat on a pseudo-terminal pair of a Linux host, 11 of 11 in its first hosted run, 40849466167, on 2026-10-29: no electrical line, no serial device) | `MBS-OP-READ`, `MBS-OP-WRITE`, `MBS-OP-PING`, `MBS-TRANS-TCP`, `MBS-TRANS-SERIAL`, `MBS-RTU-CRC`, `MBS-RTU-WIRE-MODEL`, `MBS-RTU-SILENCE`; `interop_rtu_holding_registers_are_written_and_read_back`, `interop_serial_the_silence_before_a_request_is_kept_on_the_line`; ADR-0024 |
| Modbus RTU | read, write, ping and polling subscriptions over RTU framing on a serial port, and polling on a gateway | simulator-tested; read, write and ping on a serial port are also interoperability-tested (previous row) | `MBS-OP-*`, `MBS-RTU-*` in `docs/parity/modbus-serial.md`; fake transport and fake clock, the contract suite, the upstream RTU vectors, a fuzz target; ADR-0024 |
| Modbus RTU | CRC errors, the silence before each request, a late reply after a timeout, a lost serial link and its reopen, replies from another unit | simulator-tested; the silence before each request and a lost serial link and its reopen are also interoperability-tested on a pseudo-terminal pair (job `interop-serial-port`, first hosted run 40849466167) | `MBS-RTU-CRC`, `MBS-RTU-SILENCE`, `MBS-BUS-LATE-REPLY`, `MBS-BUS-CORRELATION`; `interop_serial_the_silence_before_a_request_is_kept_on_the_line`, `interop_serial_a_lost_port_is_disconnected_and_the_next_request_reopens_it` |
| Modbus RTU | a serial device; broadcast and shared ports | planned; broadcast and shared ports not supported | no hardware record yet (HW2); `MBS-CFG-UNIT-ID`, `MBS-BUS-SHARED-PORT` |
| Modbus ASCII | read, write, ping and polling subscriptions over ASCII framing (a colon, hex, LRC, CR LF) on a serial port, 8 or 7 data bits | simulator-tested; read, write and ping on a serial port at 19200 8N1 are also interoperability-tested (next row); a 7E1 line cannot be opened on a Linux pseudo-terminal and stays simulator-tested | `MBS-OP-*`, `MBS-ASCII-*` in `docs/parity/modbus-serial.md`; fake transport and fake clock, the contract suite, the upstream ASCII vectors, a fuzz target; ADR-0024 addendum S60 |
| Modbus ASCII | read, write and ping over ASCII framing on a serial-to-IP gateway (`modbus-ascii:tcp://`) or a serial port (`modbus-ascii:///dev/ttyUSB0`): every area, writes read back, a range selection, frames of 511 characters, an exception, a unit the slave does not serve | interoperability-tested (job `interop-ascii`, diagslave 3.6 as `-m ascii -a 1` on a serial device behind socat; first hosted run 40843548924, 9 of 9, on 2026-10-29; and through the driver's own serial port, job `interop-serial-port`, diagslave 3.6 and socat on a pseudo-terminal pair of a Linux host at 19200 8N1, 11 of 11 in its first hosted run, 40849466167, on 2026-10-29: no electrical line, no serial device, and a pseudo-terminal cannot show the 7E1 of the line) | `MBS-OP-READ`, `MBS-OP-WRITE`, `MBS-OP-PING`, `MBS-TRANS-TCP`, `MBS-TRANS-SERIAL`, `MBS-ASCII-SEND`, `MBS-ASCII-LRC`, `MBS-ASCII-WIRE-MODEL`, `MBS-ASCII-TIMING`; `interop_ascii_holding_registers_are_written_and_read_back`, `interop_serial_the_silence_before_a_request_is_kept_on_the_line`; ADR-0024 |
| Modbus ASCII | LRC errors, bad digits, a missing CR or LF, noise before the colon, a late reply after a timeout, a lost serial link and its reopen, replies from another unit | simulator-tested; the inter-frame delay before a request and a lost serial link and its reopen are also interoperability-tested on a pseudo-terminal pair (job `interop-serial-port`, first hosted run 40849466167) | `MBS-ASCII-LRC`, `MBS-ASCII-PARSE`, `MBS-ASCII-RESYNC`, `MBS-ASCII-TIMING`, `MBS-BUS-LATE-REPLY`, `MBS-BUS-CORRELATION`; `interop_serial_the_silence_before_a_request_is_kept_on_the_line`, `interop_serial_a_lost_port_is_disconnected_and_the_next_request_reopens_it` |
| Modbus ASCII | a serial device; broadcast and shared ports | planned; broadcast and shared ports not supported | no hardware record yet (HW2); `MBS-CFG-UNIT-ID`, `MBS-BUS-SHARED-PORT` |
| OPC UA (M3, feature `opcua`) | a client: the secure channel and session, read, write, browse and native subscriptions | anonymous None connect/read/close interoperability-tested with open62541 (S92); extended scalar, array and matrix values supported (S95); Bytes/LocalizedText and typed read metadata supported (S98); separate registry/cache credentials and explicit plain username sessions supported (S99); staged writes with explicit read-write access and checked scalar/array/matrix encoding supported (S100); endpoint selection/overrides and private GetEndpoints probe checked (S96); pinned upstream codec corpus checked (S93), bounded request/response chunking tested (S94); all three modern policies in SIGN/SIGN_ENCRYPT and secure discovery/certificate proofs interoperability-tested (S106/S107); protected username/X.509 identities interoperability-tested on secure channels (S108); operation-driven renewal and idle channel/session recovery interoperability-tested (S109); request-driven reconnect tested with simulated links (S110) and open62541 behind Toxiproxy (S121); typed browse, readback and native change-of-state, cyclic and event subscriptions interoperability-tested locally with open62541 v1.5.9 (S113–S118) | `docs/parity/opcua.md` (slices S76 to S123 of `docs/POST_ALPHA_PLAN.md`); the client design is [ADR-0034](docs/adr/0034-opcua-client-design.md) (accepted S97) |
| OPC UA (M3, feature `opcua`) | read a scalar custom structure via `DataTypeDefinition` | interoperability-tested locally with open62541 v1.5.9 for three required scalar fields | [Repeated and mixed reads](docs/evidence/opcua-s119.md) (S119) |
| OPC UA (M3, feature `opcua`) | write and read back a scalar custom structure via `DataTypeDefinition` | interoperability-tested locally with open62541 v1.5.9 for three required fields on an anonymous None session | [Write and readback](interop/open62541/README.md#s120-custom-structure-writes) (S120) |
| OPC UA (M3, feature `opcua`) | reconnect after transport loss, subscription termination and lost write replies | interoperability-tested locally with open62541 on anonymous None sessions | [Eight transport fault cases](interop/opcua-toxi/README.md) (S121) |
| OPC UA (M3, feature `opcua`) | sessions, identities, renewal, reads, Int32 writes, browse and change-of-state subscriptions | interoperability-tested with asyncua 2.1.0 and open62541 v1.5.9 | [Twelve shared cases](docs/evidence/opcua-s122.md) (S122) |
| OPC UA (M3, feature `opcua`) | legacy dictionary reads and writes, optional string presence and lost write replies | simulator-tested | `OPCUA-READ-STRUCT-RESOLVE`, `OPCUA-WRITE-STRUCT` (S119–S120) |
| OPC UA (M3, feature `opcua`) | decode and encode one-dimensional array members | build-tested | `OPCUA-READ-STRUCT-DECODE`, `OPCUA-WRITE-STRUCT` (S119–S120) |
| Simulator (`sim`) | read, write, scripted failures, bounded read retry | simulator-tested | driver contract suite; `docs/parity/sim.md` |
| Connection cache (`ConnectionCache`, core) | one lease at a time per connection string, waiters in arrival order, the lease, wait, idle, ping and close bounds, eviction and close; subscription restore not supported | simulator-tested | the simulator and Modbus TCP over the fake transport, on the fake clock; `TOOL-CC-*` in `docs/parity/tools.md`; ADR-0030 |
| Event pump (`EventPump`, core) | named batches read at an interval after an initial delay, on a connection or a lease from the connection cache; a tick during a running fetch skipped and counted, a pause after failed fetches, start, stop and close, one consumer with at most one queued event per batch; subscription trigger, configuration files and value transformations not supported | simulator-tested | the simulator and Modbus TCP over the fake transport, on the fake clock; `TOOL-EP-*` in `docs/parity/tools.md`; ADR-0031 |
| Object PLC Mapping (`PlcEntity`, `plc_entity!`, `EntityManager`, core) | a struct mapped to tags by a declarative macro or by hand; read and write in one request each, connect and merge with per-field cache durations on the injected clock, aliases, a request timeout, every request on a lease from the connection cache; no runtime proxy | simulator-tested | the simulator and Modbus TCP over the fake transport, on the fake clock; `TOOL-OPM-*` in `docs/parity/tools.md`; ADR-0033 |
| Sensor profiles | load, validate, build tags, scale and grade measurements | simulator-tested | synthetic `sim` profiles, `profile_read` in the `examples` job |
| Sensor profiles | the same synthetic profiles against a Modbus TCP server | interoperability-tested | synthetic `modbus-tcp` profiles, `profile_read` in the `interop` job; green on the hosted runner for S30 (the `profiles` step, run 40548582722) |
| Board adapters (`boards`) | MAX31855 over SPI: thermocouple and cold-junction temperature, open and short flags, negative readings, refused frames, the three measurements (`Bad` thermocouple with no value under a fault); the Linux `/dev/spidev` read backend (`adapters-linux`) | simulator-tested | scripted `FakeSpiBus`, in-memory readers and property tests (ADR-0026); an extension with no upstream parity row; no converter was read |
| Board adapters (`boards`) | ADXL345 over I2C: identity check, the configuration written at `init`, three-axis samples at every range and resolution, single readings as measurements in `[g]`, FIFO drains into sample blocks with interval, sequence, the overrun flag and lost samples; no Linux I2C backend yet (an application supplies the `I2cBus`) | simulator-tested | scripted `FakeI2cBus` and property tests (ADR-0029); bus-mock tested, no accelerometer was read |
| Any physical device | everything | planned | `docs/hardware/TEMPLATE.md` only; no record exists |
| Linux aarch64 and armv7 | compile | build-tested | `cross` job (`cargo check`, no tests) |
| macOS, Windows | compile and test | build-tested | CI `test` matrix; results in [`STATUS.md`](STATUS.md) |

The synthetic profiles describe no real device and are labeled `synthetic`; a named
device profile needs a real register map and its own fixtures. The full matrix with
data types, byte-order modes, configuration keys, tested peers and platforms is
[`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md). Every upstream behavior claim has a
parity row in [`docs/parity/`](docs/parity); divergences from Apache PLC4X are listed
there with their references.

## Virtual factory

Run `mise run factory` from a checkout with Docker Compose and Rust. The
[factory](interop/factory/README.md) serves 19 measurements from six synthetic
devices over loopback Modbus TCP, RTU over TCP and OPC UA. The checks browse
variables, inject sensor faults, interrupt all three transports and verify
that every reading goes stale with its original timestamp before recovery.
The test removes its containers and keeps logs in `target/interop-evidence/factory/`.

To try the [profile validator](crates/stonecrab/examples/profile_validate.rs)
without Docker, replay the documented SOLO temperature controller map locally.
The synthetic input of 250 should yield 25.0 °C with good quality.

```sh
cargo run --locked --example profile_validate -- \
  profiles/documented/modbus-rtu/solo_slm1_c.toml \
  --fixture interop/factory/profiles/fixtures/solo.toml
```

Omit `--fixture` to check a profile and list the input names and types. Add
`--features opcua` before `--` when validating an OPC UA profile.

## Quick start
Clone the repository (the profiles are repository data, not shipped in the package) and run
the `profile_read` example from its root. It loads a synthetic profile, builds the tags
through the driver the connection string names, reads them with a 2 second deadline,
and logs name, value, unit, quality, origin, raw value and `sampled_at` for every
measurement through `tracing`. `--expect-good` makes it exit with status 1 unless every
measurement is of quality `Good`.

Against the simulator, with no network:

```sh
cargo run -p stonecrab --example profile_read --features full -- --expect-good
```

Against a Modbus TCP server, the pymodbus 3.8.6 container of the interoperability job
(needs Docker; run `mise install` first):

```sh
mise run interop
```

That task builds and starts `interop/pymodbus/`, runs the interop tests, the
`modbus_tcp_read` example and `profile_read --expect-good` for each profile under
`profiles/synthetic/modbus-tcp/`, writes the evidence to `target/interop-evidence/` and
removes the container. To drive one profile by hand against a running server:

```sh
interop/pymodbus/interop.sh build && \
  interop/pymodbus/interop.sh start && \
  interop/pymodbus/interop.sh wait
STONECRAB_URL='modbus-tcp://127.0.0.1:5020?address-convention=plc4x' \
  STONECRAB_PROFILE=profiles/synthetic/modbus-tcp/temperature_transmitter.toml \
  cargo run -p stonecrab --example profile_read --features full -- --expect-good
interop/pymodbus/interop.sh stop
```

To use a driver from your own code, add the crate (`cargo add stonecrab`; the default
features include the simulator, Modbus TCP and the sensor profiles) and read the crate
README:
[`crates/stonecrab/README.md`](crates/stonecrab/README.md) has the feature list and the two
smaller examples, `sim_read` and `modbus_tcp_read`, and the
[Modbus component document](crates/stonecrab/docs/components/modbus.md) has the
connection-string and address grammars.

## Continuous profile example

From a checkout, run a finite acquisition session against the simulator:

```sh
STONECRAB_DURATION_MS=5200 cargo run -p stonecrab --example profile_poll --features full -- --expect-good
```

Set `STONECRAB_URL` and `STONECRAB_PROFILE` for a Modbus TCP server, and
`STONECRAB_INTERVAL_MS` for the requested cadence. This example uses the existing
`sensors::Acquisition` API; per-measurement profile minima still apply. It reports
observations and failures, then closes its connection. See the
[sensors component](crates/stonecrab/docs/components/sensors.md#finite-continuous-profile-example)
and [hardware commissioning procedure](docs/hardware/COMMISSIONING.md).

## Current status
See [`STATUS.md`](STATUS.md) for the current engineering handoff, verification
evidence, known gaps and continuation steps, and
[`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) for what is supported, at which level and
against which peers. The 0.1.0 package on crates.io is specification-stage only, 0.2.0
is the alpha and 0.3.0 is the current release: Modbus writes and the other changes since
the alpha are in its section of [`CHANGELOG.md`](CHANGELOG.md), with the "Migration from
0.2" entry for the sensor `unit`, which became optional.
Upstream compatibility is claimed only for the rows of
[`docs/parity/modbus.md`](docs/parity/modbus.md) that say so, at the support levels above.

The original [project brief](docs/PROJECT_BRIEF.md), [specification](docs/SPEC.md),
[architecture](docs/ARCHITECTURE.md), and [coding standards](docs/CODING_STANDARDS.md)
are retained as source documents. The architecture document marks which of its diagrams
describe shipped behavior and which are deferred targets.

## Development
Install [mise](https://mise.jdx.dev/), then run `mise install`. Each task runs the commands of
the CI job or step it is named for (the mapping is in the header of `mise.toml`). The gates
run with `--all-features`, so they exercise the test kit too:

- `mise run check`: formatting, strict Clippy, tests, doctests, documentation with
  warnings denied (the crate README and every component document are doctests) and the
  no-default-features build.
- `mise run coverage`: the per-module line-coverage thresholds of ADR-0005.
- `mise run lint-attrs`: lint attributes in `lib.rs` against the section 5.1 table, crate
  level and per module.
- `mise run features`: the feature powerset (depth 2) and the crate without defaults.
- `mise run machete`: unused dependencies. `mise run dependencies`: advisories, licenses,
  bans and sources.
- `mise run fuzz`: the fuzz smoke check, 60 seconds per target.
- `mise run examples`: builds every example and runs `sim_read` and `profile_read` against
  the simulator.
- `mise run interop`: the pymodbus run described above (needs Docker).
- `mise run parity`: every `# Compatibility` id in the sources resolves to a parity row and
  every implemented row is referenced (ADR-0005 addendum).
- `mise run package`: the crate archive against its reviewed allow-list.
- `mise run dco -- <range>`: `Signed-off-by` on every commit in a range.

A plain `cargo test` builds only the default features and so runs a reduced suite; use
`cargo test --all-features` (what `mise run check` runs) for everything. The test kit's own
tests read repository files, so the full suite runs from a checkout.

The pinned development compiler is Rust 1.99.1, edition 2024; MSRV is 1.97.

Stonecrab is one crate, `crates/stonecrab`: the core contracts are at its root and the
simulator, Modbus TCP driver, sensor profiles, transport, codec and test kit are modules
behind the features above (ADR-0018). The core needs no executor.
See [contributing](CONTRIBUTING.md), [security](SECURITY.md),
[license](LICENSE), [notices](NOTICE), and [changelog](CHANGELOG.md).
Stonecrab is not affiliated with the Apache Software Foundation or Apache PLC4X.
