# Stonecrab Core
Runtime-independent foundation for Stonecrab: the items at the root of the `stonecrab`
crate. They have no executor or network dependency and are built whatever features are
on, so `stonecrab` with `default-features = false` is exactly this foundation plus the
`codec` module. Public contracts are experimental (alpha); the core holds the driver
boundary and data contracts, and protocol behavior lives in the driver modules
(`stonecrab::sim`, `stonecrab::modbus`).

See the [foundation parity record](https://github.com/TheMadBotterINC/stonecrab/blob/master/docs/parity/core.md).

Contracts: exact-width scalar values, calendar values without a time zone (ADR-0021),
lists of values (ADR-0022),
stable validated tag identifiers, capabilities,
typed errors with diagnostic context, monotonic deadlines and redacted secret formatting.
Resource budgets are finite, positive and immutable after builder validation.
Immutable tags, bounded read requests and correlated read responses are data contracts:
core does not acquire device data, a driver does. Protocol status retains bounded raw
bytes without exposing them through Debug, and write outcomes retain post-transmit
uncertainty. Bounded write requests and correlated write responses are data contracts
too; an unknown write outcome is never collapsed into a rejection or replayed.

| Capability | Support level |
| --- | --- |
| Driver boundary: `Driver`, `Connection`, `DriverRegistry`, configuration, address options, cancellation, state watch, diagnostics | simulator-tested |
| Values, tags, read and write batches, errors and correlation | simulator-tested |
| The same boundary on a real wire, through `stonecrab::modbus` (reads) | interoperability-tested |
| Subscription types and their bounded event queue: `SubscribeRequest`, `Subscription`, `QueuePolicy`, `LossCounters` | simulator-tested (unit and property tests; the simulator and `modbus` poll through them since S55) |
| Polling subscriptions: the shared producer behind `Connection::subscribe` of the simulator and `modbus` | simulator-tested |
| Native subscription contract (S114, ADR-0052) | simulator-tested with an in-memory producer. OPC UA change-of-state, cyclic and event subscriptions are interoperability-tested locally with open62541. |
| Connection cache: `ConnectionCache`, `LeasedConnection` (ADR-0030) | simulator-tested (the simulator and Modbus TCP over the fake transport, on the fake clock) |
| Event pump: `EventPump`, `TagBatch`, `BatchEvent` (ADR-0031): timer batches on connections or cache leases; no subscription trigger, configuration files or value transformations | simulator-tested (the simulator and Modbus TCP over the fake transport, on the fake clock) |
| Object PLC Mapping: `PlcEntity`, `EntityField`, `FieldValue`, `plc_entity!`, `EntityManager`, `ConnectedEntity` (ADR-0033): entities read, written, connected and merged through cache leases, per-field cache durations, aliases; no runtime proxy | simulator-tested (the simulator and Modbus TCP over the fake transport, on the fake clock) |
| Browse contract: named bounded queries, flat nodes, correlated query outcomes and truncation (S111, ADR-0049) | build-tested types/builders; Unsupported default simulator-tested; OPC UA typed browse since S113 |
| OPC UA browse | interoperability-tested with open62541 |
| Device discovery | not supported |
| Calendar values: `PlcSignedDuration`, `PlcDate`, `PlcTimeOfDay`, `PlcDateTime` (ADR-0021) | build-tested (unit and property tests); no driver decodes them yet |
| Lists: `PlcValue::List`, `PlcValueType::List` (ADR-0022) | simulator-tested (unit tests; the Modbus driver reads and writes them through array selections over the fake transport) |
| Bytes and bounded ordered structures: `PlcValue::Bytes`, `PlcValue::Struct`, `PlcStruct` (ADR-0036) | build-tested; OPC UA ByteString/LocalizedText interoperability-tested |
| Independent source/server timestamps: `ReadItem::source_time`, `ReadItem::server_time` | build-tested; OPC UA interoperability-tested |
| Raw values (`RawValue`) | not supported |
| Hardware verification | planned |

`simulator-tested` means the driver contract suite of the `testkit` feature runs against
the `sim` driver and the contracts have unit, property and documentation tests;
`interoperability-tested` means the Modbus driver, built on these contracts, reads from
an independent server (pymodbus 3.8.6) in the `interop` job. The core itself implements
no driver. `Timeouts.idle` is enforced only by a supervised connection guard (S57,
ADR-0014 addendum): it closes a link no request has used for that long, and the next
request reopens it; the simulator and an unsupervised guard ignore it.

Read builders require explicit `ResourceLimits`. Duplicate identifiers and over-budget
requests fail before any transport exists. Response builders reject missing, duplicate
or unexpected identities and invalid sampling intervals; per-item failures remain data.
Cancellation tokens, the injectable `Clock`, `OpFuture` and connection-state observation
are primitives; the `Driver`, `Connection` and `DriverRegistry` traits define the driver
boundary, and a connection enforces the token and the default-deadline rule (ADR-0011).
`Connection::subscribe` is a provided method that answers `Unsupported` until a driver
overrides it (ADR-0020); the simulator and the Modbus driver override it with one polling
producer (S55, ADR-0020 addendum). A subscription request names its kind and its
`QueuePolicy`; the `Subscription` it yields discloses whether it polls and at which
interval, holds at most `ResourceLimits::max_queued_events` events, and counts every event
its policy gives up in `LossCounters`: backpressure loses none, coalescing keeps the latest
value per tag, and dropping discards the oldest. A polling subscription owns its producer
future and polls it while `recv` (which takes `&mut self`) waits on an empty queue, with no
executor and nothing spawned; ticks it could not sample (a read still running, nobody waiting, the connection's
in-flight slot taken, the link being re-established) count in `LossCounters::skipped`,
and none is made up later.
A driver with options only it understands carries them in the configuration's
`DriverOptions` slot (ADR-0008), and `Driver::parse_address` takes the caller's
`AddressOptions` so an address convention is chosen explicitly, never inferred.

```rust
use stonecrab::{Deadline, PlcValue, TagId};
use std::time::{Duration, Instant};

let tag = TagId::new("energy_counter")?;
let value = PlcValue::U64(u64::MAX);
let now = Instant::now();
let deadline = Deadline::after(now, Duration::from_secs(1))?;
assert_eq!(tag.as_str(), "energy_counter");
assert_eq!(value.as_u64(), Some(u64::MAX));
assert_eq!(value.as_f64(), None);
assert_eq!(deadline.remaining(now), Some(Duration::from_secs(1)));
# Ok::<(), stonecrab::PlcError>(())
```

## Native subscription contract

`SubscribeRequestBuilder::tag_with_options` associates `SubscribeOptions` with a
tag ID without changing the order of `items()`. Use `options(id)` to inspect a
tag's explicit parameters. Default options are equivalent to `tag`. The simulator
and Modbus polling drivers reject explicit native options before I/O with
`Unsupported(Operation::Subscribe)`.

- The sampling interval may be zero to request the fastest available sampling.
  A cyclic delivery interval must still be positive.
- The requested server queue size is independent of the local queue limit.
- Only `SubscriptionKind::Event` accepts an ordered selection of unique field names.
  The total size of all field names must fit `ResourceLimits::max_buffered_bytes`.

`SubscriptionSender::native` creates a bounded queue with mode `Native` and no
polling interval. It starts no task. A producer can record per-tag setup errors
with `with_refusal` on the receiver. The caller can inspect `refused()` even when
other tags succeed. Each refusal needs a unique tag ID, counts toward
`max_items_per_request` and takes no space in the event queue.

`record_native_loss` adds server overflow indications, missing sequence numbers
and unrecognized notifications to separate saturating counters in `LossCounters`.
One overflow indication may cover several lost samples. These counters are
independent of local queue loss and skipped ticks. `LossCounters::skipped`
also counts missed native cyclic reports once samples are available.

When a producer calls `end(ErrorKind::Disconnected)`, a waiting receiver wakes
and `recv()` drains queued events before returning `None`. The consumer can inspect
`end_reason()` to distinguish a failure from ordinary sender drop.

OPC UA reports `SubscriptionMode::Native` for `ChangeOfState`, `Cyclic(period)`
and `Event`. The cyclic period belongs to the request. For all three kinds
`stream.interval()` returns `None` because the driver uses native monitoring.
The consumer drives delivery by polling `recv()`. After a disconnect, create
a new subscription explicitly.

Dropping a subscription or calling `unsubscribe()` stops local delivery and
discards queued events. A native driver can defer server cleanup. Call
`unsubscribe_and_wait().await` to wait for cleanup and receive the final loss
counters. Cleanup failure leaves local delivery stopped. Polling subscriptions
have no server cleanup to await.

## Connection cache
`ConnectionCache` is the first PLC4X tool in Stonecrab (ADR-0030; upstream's
`PlcConnectionCache`). It opens one connection per connection string through a
`DriverRegistry` and lends it to one holder at a time as a `LeasedConnection`, which is
itself a `Connection`: calls go through to the cached connection, and dropping the lease
gives the connection back instead of closing it. Other callers for the same string wait in
arrival order, at most `ResourceLimits::max_pending_requests` of them, the holder included.

Every bound is measured on the injected `Clock` and applied when the cache or a lease is
called; the cache spawns nothing. A lease older than `max_lease_time` (default one minute)
fails every later call with `Timeout`, and a waiter takes the connection over. A `get` gives
up after `max_wait_time` (30 s) in the queue, closes connections nobody leased for
`max_idle_time` (five minutes), pings a connection idle for `idle_ping_threshold` (30 s)
before lending it, bounded by `ping_timeout` (5 s), and replaces one whose ping failed or
whose earlier lease saw `Disconnected` or `Timeout`. A connection without ping
(`Capabilities.ping` false, such as the simulator's) is lent without one. Closes are bounded
by `close_timeout` (5 s). `close` and `remove` force-close; `len`, `active_leases` and
`connection_strings` report what the cache holds. Subscriptions made through a lease are
not restored on a replacement connection (deferred, `TOOL-CC-RESTORE`).

```rust
# #[cfg(all(feature = "sim", feature = "testkit"))]
# fn main() -> Result<(), stonecrab::PlcError> {
use std::sync::Arc;
use std::time::Duration;
use stonecrab::sim::{SimDevice, SimDriver};
use stonecrab::testkit::{FakeClock, block_on_with, poll_once};
use stonecrab::{ConnectionCache, DriverRegistry, ErrorKind};

let clock = FakeClock::default();
let mut registry = DriverRegistry::new();
registry.register(Arc::new(
    SimDriver::new()
        .with_clock(Arc::new(clock.clone()))
        .with_device("bench", SimDevice::new())?,
))?;
let cache = ConnectionCache::builder(Arc::new(registry), Arc::new(clock.clone()))
    .max_lease_time(Duration::from_secs(10))
    .build()?;

let lease = block_on_with(&clock, cache.get("sim://bench"))?;
let mut waiter = cache.get("sim://bench");
assert!(poll_once(&mut waiter).is_pending(), "one lease at a time");
drop(lease);
assert!(poll_once(&mut waiter).is_ready(), "the next caller gets the same connection");
assert_eq!(cache.len(), 1);
block_on_with(&clock, cache.close())?;
let refused = block_on_with(&clock, cache.get("sim://bench")).err().map(|error| error.kind());
assert_eq!(refused, Some(ErrorKind::Disconnected));
# Ok(())
# }
# #[cfg(not(all(feature = "sim", feature = "testkit")))]
# fn main() {}
```

## Event pump
`EventPump` is the second PLC4X tool in Stonecrab (ADR-0031; upstream's `EventPump` with
timer-triggered `TagBatch`es). A `TagBatch` is a named `ReadRequest` read in one
`Connection::read` per fetch, on a connection it borrows (`TagBatch::on_connection`) or on
a lease from a `ConnectionCache` taken for each fetch and given back after it
(`TagBatch::on_cache`). Its ticks start `initial_delay` after `start_batch` and come every
`interval`. A tick that falls due while the batch's fetch runs is skipped and counted, and
the next fetch waits for the next tick. After a failed fetch the batch pauses for 1 s,
doubled per further failure up to 60 s, as upstream does.

The consumer awaits `recv`, which drives every started batch on the injected `Clock` while
it waits and returns the next `BatchEvent`: the batch's name, the response or the fetch's
error, and the ticks the batch skipped since its previous event. Nothing is spawned and
nothing runs between calls; the queue holds at most one event per batch, so a slow consumer
costs skipped ticks, not memory. Batches on different connections run independently. `recv`
is cancel-safe: a read in flight stays with its batch and goes on at the next call.

```rust
# #[cfg(all(feature = "sim", feature = "testkit"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use std::time::Duration;
use stonecrab::sim::{FailureStep, SimAddress, SimDevice, SimDriver, SimTag};
use stonecrab::testkit::{FakeClock, block_on_with};
use stonecrab::{
    Clock, Connection, DriverRegistry, ErrorKind, EventPump, PlcValue, ReadRequest, Tag,
    TagBatch, TagId,
};

let clock = FakeClock::default();
let device = SimDevice::new();
device.set("level", SimTag::new(PlcValue::U16(840)))?;
let driver = SimDriver::new().with_clock(Arc::new(clock.clone())).with_device("bench", device)?;
let bench = driver.device("bench").ok_or("no device")?;
let mut registry = DriverRegistry::new();
registry.register(Arc::new(driver))?;
let connection = block_on_with(&clock, registry.connect("sim://bench"))?;
let level = Tag::new(TagId::new("level")?, Arc::new(SimAddress::parse("STATE/level:u16")?));
let request = ReadRequest::builder(connection.limits()).tag(level).build()?;

let mut pump = EventPump::new(&clock);
let batch = TagBatch::on_connection("tank", &*connection, request, Duration::from_millis(500))?
    .initial_delay(Duration::from_millis(250));
pump.add_batch(batch)?;
pump.start_batch("tank")?;
let start = clock.now();

// The first read times out after the connection's request timeout (5 s): the ticks that
// fell due meanwhile are skipped, and the batch goes on after a one-second pause.
bench.push_failure(FailureStep::Timeout)?;
let failed = block_on_with(&clock, pump.recv())?.ok_or("the batch runs")?;
assert_eq!(failed.outcome.err().map(|error| error.kind()), Some(ErrorKind::Timeout));
assert_eq!((failed.skipped, clock.now() - start), (10, Duration::from_millis(5250)));
let next = block_on_with(&clock, pump.recv())?.ok_or("the batch runs")?;
assert!(next.outcome.is_ok());
assert_eq!((next.skipped, clock.now() - start), (1, Duration::from_millis(6250)));
pump.close();
# Ok(())
# }
# #[cfg(not(all(feature = "sim", feature = "testkit")))]
# fn main() {}
```

## Object PLC Mapping
Object PLC Mapping is the third PLC4X tool in Stonecrab (ADR-0033; upstream's
`PlcEntityManager` with `@PlcEntity` types). A type implements `PlcEntity` to map its fields
to tags: a table of `EntityField`s (the field's name, its address or an alias `${name}`, and
an optional cache duration) and the conversion of each field from and to a `PlcValue`
through `FieldValue`. The declarative macro `plc_entity!` writes the struct and that
implementation, a field followed by `=> "address"` being mapped; a type the macro cannot
express implements the trait by hand. A mapped field whose type has no `FieldValue` does not
compile, and a value a field cannot hold is `InvalidConfig` naming the field.

`EntityManager` parses each address with the connection string's driver and sends every
request on a lease from a `ConnectionCache`, given back after it, with a request timeout of
one second by default. `read` fills a new entity in one read and `write` writes all its
fields in one write; `connect` and `merge` do the same and keep the entity attached as a
`ConnectedEntity`, whose `refresh` reads again, in one request, only the fields whose cache
duration has passed on the injected `Clock`. A field without a cache duration (upstream's
-1) is read at every refresh. `disconnect` gives the entity back. Nothing is spawned and a
connected entity holds no lease.

```rust
# #[cfg(all(feature = "sim", feature = "testkit"))]
# fn main() -> Result<(), stonecrab::PlcError> {
use std::sync::Arc;
use std::time::Duration;
use stonecrab::sim::{SimDevice, SimDriver, SimTag};
use stonecrab::testkit::{FakeClock, block_on_with};
use stonecrab::{ConnectionCache, DriverRegistry, EntityManager, PlcValue};

stonecrab::plc_entity! {
    #[derive(Debug, Default)]
    struct Tank {
        level: u16 => "STATE/level:u16",
        setpoint: i16 => "${setpoint}" (cache = Duration::from_secs(5)),
        label: String,
    }
}

let clock = FakeClock::default();
let device = SimDevice::new();
device.set("level", SimTag::new(PlcValue::U16(840)))?;
device.set("setpoint", SimTag::new(PlcValue::I16(900)))?;
let mut registry = DriverRegistry::new();
registry.register(Arc::new(
    SimDriver::new().with_clock(Arc::new(clock.clone())).with_device("bench", device)?,
))?;
let registry = Arc::new(registry);
let cache = ConnectionCache::builder(Arc::clone(&registry), Arc::new(clock.clone())).build()?;
let manager = EntityManager::new(&cache, &registry, &clock)
    .with_alias("setpoint", "STATE/setpoint:i16");

let mut tank = block_on_with(&clock, manager.connect::<Tank>("sim://bench"))?;
assert_eq!((tank.entity().level, tank.entity().setpoint), (840, 900));
assert_eq!(block_on_with(&clock, tank.refresh())?, 1, "only the level: the setpoint is fresh");
let mut tank = tank.disconnect();
tank.setpoint = 950;
let response = block_on_with(&clock, manager.write("sim://bench", &tank))?;
assert_eq!(response.confirmed_count(), 2);
assert_eq!(cache.active_leases(), 0);
# Ok(())
# }
# #[cfg(not(all(feature = "sim", feature = "testkit")))]
# fn main() {}
```

## Bytes, structures and server time (S98)

`PlcValue::Bytes(Vec<u8>)` preserves opaque octets, including empty bytes, separately
from Null and List of U8. `PlcValue::Struct(PlcStruct)` holds ordered named fields.
Construct with `PlcStruct::new(Vec<(String, PlcValue)>)`; inspect with `fields()` or
`get()`, or take ownership with `into_fields()`. Duplicate names are `InvalidConfig`;
more than 1024 fields, 64 composite levels through lists/structures, or 1048576 nodes
within the structure are `ResourceLimit`. Validation and rejected-tree disposal are
iterative. Existing caller-created top-level Lists remain caller-owned data. Neither
new value coerces to a number or Boolean. Type ordering appends Bytes then Struct after
List; values retain only partial equality because they can contain floats.

`ReadItem::server_time()` defaults to None, and `with_server_time()` attaches a server's
actual timestamp independently of source_time and local monotonic sampled_at. Both
successful and failed reads can retain these timestamps and their original status.

## Browse contract (S111)

`BrowseRequest::builder(connection.limits())` accepts named queries through `query(TagId,
&str)`, plus deadline/cancellation. Text is opaque, at most 8192 UTF-8 bytes, and blank
means the driver's default start. Duplicate identities, empty batches and the query
count bound are checked before insertion. Query Debug shows identity and byte length,
not raw unvalidated text. `ResourceLimits::max_browse_nodes` defaults to 10000 positive
nodes across the entire response; programmatic configuration can raise it. Protocol
walk limits are separate and cannot loosen this connection safety bound.

`BrowseResponse::builder` accepts one `BrowseResult` per query, restores caller order,
and retains a typed `ItemError`/status as query data. Successful outcomes contain flat
`Vec<BrowseNode>` lists. Each node's optional parent index must precede the child within
that query, so cycles/dangling parents are rejected and destruction is not recursive.
Same-name siblings and repeated addresses remain distinct. Total node overflow is a
ResourceLimit error; a driver that stops its bounded walk reports `truncated` explicitly.
A failed query cannot simultaneously report successful truncation.

A node has a reusable `Arc<dyn ProtocolAddress>`, display name, readable/writable flags,
optional `PlcValueType`, array dimensions and immutable string metadata. Unknown shape
is None, scalar shape is an empty dimension list, and zero extents mean unknown length;
metadata never allocates value arrays or infers counts. Names/option values are bounded
to 8192 bytes, keys to 256 bytes, options to 32 and rank to 32. Type annotations cannot
contradict an address hint. Empty and Unicode display names remain data.

`Connection::browse` is additive and object safe. Its provided method always returns
`Unsupported(Operation::Browse)` with zero-latency Validation diagnostics and no I/O,
even if the request is cancelled/expired. Overrides must enforce the actual connection
limits, default request deadline, cancellation and bounded continuation cleanup.
`LeasedConnection` forwards through its existing lease gate. The simulator and Modbus keep
the unsupported default. OPC UA overrides it with a bounded hierarchical walk.

An optional `filter` on the request builder runs once per validated node, children
before parents. Rejecting an item drops its subtree. The original traversal budget
and truncation flags stand, and parent indices refer to the retained list. Keep
predicates fast and nonblocking because they run on the caller's task.
