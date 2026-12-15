# Stonecrab
An independent native Rust industrial protocol library, built for sensor acquisition
first. **Alpha**: pre-release versions with experimental APIs. This is one crate, with one
version: the runtime-independent core contracts are at the crate root, and the codec, the
transports, the in-process simulator, the Modbus drivers (TCP, also over UDP and TLS, RTU and
ASCII), declarative sensor profiles, the board adapters and the test kit are modules,
switched on by Cargo features. No physical device has been tried: the serial and SPI code
has met only software peers and pseudo-terminals, and nothing is hardware-verified.

```sh
cargo add stonecrab        # the simulator, the Modbus drivers and the sensor profiles
```

The opt-in `opcua` feature requires this checkout. It is absent from the
published 0.3.0 release and from the `default` and `full` feature sets.

Importing this crate performs no I/O. See the
[compatibility matrix](https://github.com/TheMadBotterINC/stonecrab/blob/master/docs/COMPATIBILITY.md)
for what is supported and at which level, and the
[foundation parity record](https://github.com/TheMadBotterINC/stonecrab/blob/master/docs/parity/core.md)
for the contracts. Upstream compatibility is claimed only where a parity row says so.

## Features and modules
| Feature | Module | Pulls in | Default |
| --- | --- | --- | --- |
| none | the core at the crate root, and `stonecrab::codec` | `thiserror`, `bytes` | always built |
| `sim` | `stonecrab::sim`, the in-process simulator | `tracing` | yes |
| `modbus` | `stonecrab::modbus`, the Modbus TCP (over TCP, UDP and, with `tls`, TLS), RTU and ASCII drivers (reads and writes) | `transport`, `serial`, `tracing` | yes |
| `sensors` | `stonecrab::sensors`, sensor profiles and the TOML loader | `serde`, `toml` | yes |
| `full` | the same set as the defaults, spelled out; the `profile_read` example requires it | `sim`, `modbus`, `sensors` | no |
| `transport` | `stonecrab::transport`, deadline-bounded transports and the Tokio TCP and UDP transports | `tokio` | no (on through `modbus`, `serial`, `tls`, `opcua`, `adapters-linux` and `testkit`) |
| `serial` | the serial transport in `stonecrab::transport` (`SerialFactory`, `SerialTransport`) | `transport`, `serial2` | no (on through `modbus`) |
| `tls` | the TLS transport in `stonecrab::transport` (`TlsFactory`, `TlsSettings`) and, with `modbus`, `modbus-tcp:tls` | `transport`, `rustls` and `tokio-rustls` on the `ring` provider (C code: needs a C compiler) | no |
| `opcua` | `stonecrab::opcua` provides secure or explicit None sessions, protected username and X.509 identities, typed reads and opt-in writes including scalar custom structures, renewal, reconnect, typed browse and native change-of-state, cyclic and event subscriptions | `transport`, `tracing`, `getrandom`, `aws-lc-rs`, `aws-lc-sys`, `rustls-webpki`, `rustls-pki-types`, `roxmltree` | no |
| `boards` | `stonecrab::boards`, direct board adapters: the MAX31855 thermocouple converter over an `SpiBus` and the ADXL345 accelerometer over an `I2cBus` | `sensors` | no |
| `adapters-linux` | `LinuxSpiDev`, a `/dev/spidev` node read on a worker thread | `boards`, `transport` | no |
| `testkit` | `stonecrab::testkit`, fakes, scripted peers, golden-vector loader and the driver contract suite | `transport`, `serde`, `serde_json`, `toml`, Tokio `macros` | no |

`default-features = false` is the Tokio-free core: the crate root and the codec, which pull
`thiserror` and `bytes` only. Tokio enters the crate through the `transport` feature and
no other, so connections made by `modbus` must run inside a Tokio runtime with the time
driver enabled. Parsing a connection string or an address opens no socket. The Modbus
connection-string and address grammars are in the `stonecrab::modbus` module
documentation.

The foundation re-exported at the root includes scalar values, identifiers,
capabilities, errors, deadlines, redacted secrets, immutable tags, bounded read requests,
correlated read results, original protocol diagnostics and explicit unknown write
outcomes, and the `Driver`, `Connection` and `DriverRegistry` boundary. Those are pure data
contracts and traits. A driver implements the operations for each protocol.

| Capability | Support level |
| --- | --- |
| Core contracts through `DriverRegistry`, `Driver` and `Connection` (always built) | simulator-tested |
| `sim`: in-process simulator, read and write, scripted failures | simulator-tested |
| `modbus`: Modbus TCP connect, close and reads of coils, discrete inputs, holding registers and input registers (FC01 to FC04) | interoperability-tested |
| `modbus`: reconnect, retry, cancellation, timeout, late-reply discard | simulator-tested |
| `modbus`: write of coils and holding registers (FC15, FC06, FC16), refused unless the connection string says `access=read-write` | interoperability-tested |
| `modbus`: text types `CHAR`, `WCHAR`, `STRING(n)` and `WSTRING(n)`, read and written | simulator-tested |
| `modbus`: Modbus TCP over UDP (`modbus-tcp:udp`) reads, writes and ping, with lost, delayed, duplicated and reordered replies | interoperability-tested (job `interop-udp`, run 40830080420, 6 of 6); simulator-tested on loopback UDP |
| `modbus` and `tls`: Modbus TCP over TLS (`modbus-tcp:tls`, default port 802) reads, writes and ping over TLS 1.3 or 1.2, the server verified against the authorities of `tls.trust-store` and its host name, mutual TLS with `tls.keystore`; untrusted, expired and misnamed certificates are `Trust` | interoperability-tested (job `interop-tls`, pymodbus 3.8.6 with mutual TLS, 3 of 3 locally and in its first hosted run, 40880582023, on 2026-10-29); simulator-tested on loopback sockets against rustls's server |
| `modbus`: Modbus RTU (`modbus-rtu`) reads, writes and ping over a gateway (`modbus-rtu:tcp`) or a serial port (`modbus-rtu:///dev/ttyUSB0`), every area, writes read back, frames of 255 bytes, an exception, a unit the slave does not serve | interoperability-tested (jobs `interop-rtu`, diagslave 3.6 as `-m enc -a 1`, and `interop-rtu-pty`, as `-m rtu -a 1` on a serial device behind socat, 9 of 9 each locally and in their first hosted runs, 40838776577 and 40843548924, on 2026-10-29; and through the driver's own serial port, job `interop-serial-port`, diagslave 3.6 as `-m rtu -a 1` on a pseudo-terminal pair of a Linux host, 11 of 11 in its first hosted run, 40849466167, on 2026-10-29, with the silence before a request and the reopen of a lost port; no electrical line or device) |
| `modbus`: Modbus RTU (`modbus-rtu`) reads, writes, ping and polling over a serial port or a gateway, with CRC errors, the silence before a request, late-reply drain and reopen | simulator-tested; reads, writes, ping, the silence before a request and the reopen of a lost port on a serial port are also interoperability-tested (job `interop-serial-port`, previous row) |
| `modbus`: Modbus ASCII (`modbus-ascii`) reads, writes and ping over a gateway (`modbus-ascii:tcp`) or a serial port (`modbus-ascii:///dev/ttyUSB0`), every area, writes read back, frames of 511 characters, an exception, a unit the slave does not serve | interoperability-tested (job `interop-ascii`, diagslave 3.6 as `-m ascii -a 1` on a serial device behind socat, first hosted run 40843548924, 9 of 9, on 2026-10-29; and through the driver's own serial port, job `interop-serial-port`, diagslave 3.6 as `-m ascii -a 1` on a pseudo-terminal pair of a Linux host at 19200 8N1, 11 of 11 in its first hosted run, 40849466167, on 2026-10-29; a pseudo-terminal forces eight data bits and no parity, so the 7E1 of the line is not observed, and there is no electrical line or device) |
| `modbus`: Modbus ASCII (`modbus-ascii`) reads, writes, ping and polling over a serial port (7 or 8 data bits) or a gateway, with LRC errors, noise before the colon, late-reply drain and reopen | simulator-tested; reads, writes and ping on a serial port at 19200 8N1, the inter-frame delay before a request and the reopen of a lost port are also interoperability-tested (job `interop-serial-port`, previous row); a 7E1 line cannot be opened on a Linux pseudo-terminal and stays simulator-tested |
| Subscribe by polling (`sim` and `modbus`): cyclic and change-of-state, event refused; on a clock that never sleeps (the simulator's default) change-of-state is refused and the interval paces nothing | simulator-tested |
| Connection cache (`ConnectionCache`, always built): one lease at a time per connection string, waiters in order, lease, wait, idle, ping and close bounds on the injected clock, `remove` and `close`; subscriptions are not restored on a replacement connection | simulator-tested |
| Event pump (`EventPump`, always built): named batches of tags read at an interval after an initial delay, on a connection or a cache lease, skipped ticks counted, a pause after failed fetches, delivered through `recv` with no spawned task; no subscription trigger, configuration files or value transformations | simulator-tested |
| Object PLC Mapping (`PlcEntity`, `plc_entity!`, `EntityManager`, always built): a struct mapped to tags by a declarative macro or by hand, read, written, connected and merged through cache leases, per-field cache durations, aliases; no runtime proxy | simulator-tested |
| Core browse types/builders and provided `Connection::browse` (S111) | build-tested; default Unsupported checked by the shared contract suite; OPC UA typed browse since S113 |
| OPC UA browse | interoperability-tested with open62541 |
| OPC UA scalar custom structure reads via `DataTypeDefinition` | interoperability-tested locally with open62541 v1.5.9 for three required scalar fields |
| OPC UA scalar custom structure writes and readback via `DataTypeDefinition` | interoperability-tested locally with open62541 v1.5.9 for three required fields on an anonymous None session |
| OPC UA legacy dictionary reads and writes, optional string presence and lost write replies | simulator-tested |
| One-dimensional array members in OPC UA structures | build-tested with encoder, decoder and dictionary unit tests |
| OPC UA native change-of-state, cyclic and event subscriptions | interoperability-tested locally with open62541 on anonymous None sessions |
| Device discovery | not supported |
| `sensors`: synthetic profiles against the simulator | simulator-tested |
| `sensors`: synthetic profiles against a Modbus TCP server | interoperability-tested |
| `boards`: MAX31855 over SPI (decode, faults, measurements) and the Linux `/dev/spidev` backend, over scripted buses and in-memory readers | simulator-tested |
| `boards`: ADXL345 over I2C (identity, configuration, decode, FIFO sample blocks with overflow and loss), over a scripted bus; no Linux I2C backend yet | simulator-tested |
| Hardware verification | planned |

## OPC UA capabilities

With the `opcua` feature, `Driver::capabilities()` and
`Connection::capabilities()` report the same operations.

| Driver | Read | Write | Subscribe | Browse | Ping | Discover |
| --- | --- | --- | --- | --- | --- | --- |
| OPC UA | yes | yes | Native | yes | no | no |

Connections default to read-only. The `discovery` option controls endpoint
selection during secure connection setup. It cannot locate devices on the network.

For a custom OPC UA value, call `Connection::read` with the variable's address.
The driver decodes scalar binary structures into `PlcValue::Struct` in field
order. Use `PlcStruct::get` to look up a field by name. With no matching
definition, `typeId` holds the encoding node's canonical text and `body` holds
the original bytes or `Null`.

To write a custom structure, enable `access=read-write`. Add
`item(tag, PlcValue::Struct(fields))` to the `WriteRequest` builder.
Use a scalar variable's `Value` address without a type suffix or index range.
Supply all required fields by name. The driver resolves the layout from
metadata and encodes the fields in declaration order. It rejects unresolved
layouts, unknown fields and missing required fields per item. The opaque
`typeId` and `body` pair cannot bypass these checks. Arrays of structures
and custom structure subscription values remain unsupported.

For OPC UA subscriptions, call `Connection::subscribe` with `SubscriptionKind::ChangeOfState`
for data changes, `Cyclic(period)` to repeat the latest samples, or `Event`
to receive an ordered structure of selected fields.
Check `refused()` for individual setup failures. Calling `recv()` drives the
shared Publish request and channel renewal. Use `unsubscribe_and_wait().await`
to wait for server cleanup. After a disconnect, subscribe again explicitly.
See the native subscription examples in the `stonecrab::opcua` module docs.

## Interoperability tests

`interoperability-tested` means the code ran against an independent server.
OPC UA was checked against open62541 v1.5.9 and asyncua 2.1.0. Modbus CI used
pymodbus 3.8.6 (job `interop`) and, over UDP, diagslave 3.6 (job `interop-udp`,
first hosted run 40830080420, 6 of 6 on 2026-10-29) and, for Modbus RTU over a TCP gateway,
diagslave 3.6 again (job `interop-rtu`, first hosted run 40838776577, 9 of 9 on
2026-10-29), and for Modbus RTU and Modbus ASCII through a pseudo-terminal that
socat bridges to a gateway carrier, diagslave 3.6 once more (jobs `interop-rtu-pty` and
`interop-ascii`, first hosted run 40843548924, 9 of 9 each, on 2026-10-29). For the serial
carrier of both drivers the independent server is diagslave 3.6 with socat on a
pseudo-terminal pair of a Linux host (job `interop-serial-port`, first hosted run
40849466167, 11 of 11 per framing, on 2026-10-29); a pseudo-terminal forces eight data bits
and no parity and is no electrical line, so parity, data bits and flow control are not
observed there and nothing is `hardware-verified`. Over TLS the independent server is
pymodbus 3.8.6 on Python's ssl module (OpenSSL 3.5) with mutual TLS and a PKI that openssl
makes at run time (job `interop-tls`, 3 of 3 locally and in its first hosted run,
40880582023, on 2026-10-29).
The levels of each module are in its own documentation page (the component documents in
`docs/components/` of this crate); the table above is the crate's view of the same
evidence.

## The test kit
`stonecrab::testkit` (feature `testkit`, off by default, not a runtime feature) ships the
driver contract suite, `ContractSuite`, so that the author of a new `Driver` can run the
same cases against it, and the deterministic fakes that make such tests repeatable: a fake
clock, a fake transport, scripted peers and a golden-vector loader. It is a module of this
crate, and not a separate test crate, because a test crate that depends on `stonecrab`
while `stonecrab` uses it in its own tests would be a dev-dependency cycle (ADR-0018).
Its own tests and doctests read files of the repository (`testdata/`, `fixtures/`), which
the packaged archive does not contain, so the full suite runs from a checkout with
`cargo test --all-features`. A plain `cargo test` runs the reduced suite without it.

## Quick start with a Modbus TCP server
The examples, profiles and interop jobs named below are in the
[repository](https://github.com/TheMadBotterINC/stonecrab), not in this package: run the
commands from a checkout.

The `modbus_tcp_read` example registers `ModbusTcpDriver`, parses the connection string
first so that it can take the configuration's address options before `connect` consumes it,
reads one tag within 2 seconds and logs name, value, outcome and `sampled_at` through
`tracing`. `STONECRAB_URL` is the connection string (default `modbus-tcp://127.0.0.1:5020`;
add `?address-convention=plc4x` to use bare addresses such as `40001`) and
`STONECRAB_ADDRESS` the address (default `holding-register:13:UINT`):

```sh
STONECRAB_URL=modbus-tcp://192.0.2.10:502 \
  cargo run -p stonecrab --example modbus_tcp_read --features modbus
```

It needs a reachable Modbus TCP server and exits with status 1, after logging an error event,
when the connection or the read fails. The repository's `interop` CI job runs it against
pymodbus 3.8.6 (`mise run interop` runs the job locally; it needs Docker).

## Quick start with the simulator
The `sim_read` example builds a registry with a simulated device `bench`, connects with
`registry.connect("sim://bench")`, reads a temperature, a counter and a flag within a
500 ms deadline and logs each result through `tracing` (it installs its own
`tracing-subscriber` formatter; the library never does):

```sh
cargo run -p stonecrab --example sim_read --features sim
```

```text
 INFO connect{scheme="sim" endpoint=bench op="connect" request_id=0}: stonecrab::sim::connection: sim connection established
 INFO sim_read: name=temperature value=F32(21.5) outcome="ok" sampled_at=5
 INFO sim_read: name=counter value=U32(100) outcome="ok" sampled_at=5
 INFO sim_read: name=running value=Bool(true) outcome="ok" sampled_at=6
 INFO close{scheme="sim" endpoint=bench op="close" request_id=2}: stonecrab::sim::connection: sim connection closed
```

`sampled_at` is microseconds since the example started. The example exits with status 0
on success and 1, after logging an error event, on any failure.
The `sampled_at` values vary from run to run.

## Quick start with a sensor profile
The `profile_read` example loads a synthetic profile from the repository's `profiles/`
directory, validates it, builds its tags through the driver the connection string names,
reads them within 2 seconds, turns the response into measurements and logs name, value,
unit, quality, origin and (when the profile keeps it) the raw value through `tracing`.
`STONECRAB_URL` (default `sim://bench`) and `STONECRAB_PROFILE` (default
`profiles/synthetic/sim/temperature_transmitter.toml`, read from the current directory, so
run it from a checkout of the repository) select the connection and the profile. It needs
the `full` feature and, with `--expect-good`, exits with status 1 unless every measurement
is of quality `Good`:

```sh
cargo run -p stonecrab --example profile_read --features full -- --expect-good
```

```text
 INFO profile_read: name=process_temperature value=F64(3.1415929794311523) unit=Cel quality=good origin=Synthetic sampled_at=4 raw=F32(3.141593)
 INFO profile_read: name=process_temperature_le value=F32(3.141593) unit=Cel quality=good origin=Synthetic sampled_at=6 raw=F32(3.141593)
 INFO profile_read: read complete profile=synthetic_temperature_transmitter_sim measurements=2 split_into=1
```

The simulated device `bench` holds the values of the Modbus interoperability register map,
so a profile under `profiles/synthetic/modbus-tcp/` read from a pymodbus server (see
`interop/pymodbus/README.md`) yields the same measurements. The `sampled_at` values vary
from run to run, and the connect and close span events are omitted above.

```rust
use stonecrab::{PlcValue, TagId};

let tag = TagId::new("boiler_temp")?;
let value = PlcValue::I16(-125);
assert_eq!(tag.as_str(), "boiler_temp");
assert_eq!(value.as_i64(), Some(-125));
assert_eq!(value.as_u64(), None);
# Ok::<(), stonecrab::PlcError>(())
```
