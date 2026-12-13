# Stonecrab Sensors
Declarative sensor profiles for Stonecrab: versioned TOML data that maps protocol
addresses to named measurements, with a data type, byte and word order, a scaling
pipeline, a unit, quality rules and the evidence behind it. A profile contains no
executable code and is never written by this library. The module is `stonecrab::sensors`,
behind the `sensors` feature (on by default).

This module currently offers the schema types, a bounded loader, semantic validation, the
measurement pipeline, a stale tracker and an acquisition loop: `SensorProfile::from_toml`,
`SensorProfile::validate`, `SensorProfile::validate_for`, `SensorProfile::tags`,
`SensorProfile::measurements`, `StaleTracker`, `Acquisition`, `Measurement`, `Quality`,
`Unit`, `ProfileId`, `SchemaVersion` (versions 1 and 2; any other
value is `ProfileError::IncompatibleSchema`), `DeviceApplicability`,
`ConnectionRequirements`, `MeasurementDef`, `ScaleStep`, `ValueRange`, `StatusField`,
`QualityMapping`, `ValueRule`, `Provenance`, `ValidationStatus` and `ProfileError`. The loader checks
the shape of a document, `validate` checks its meaning, `tags` asks a driver to parse its
addresses and `measurements` turns a read response into qualified engineering values;
`StaleTracker` marks retained values stale and `Acquisition` reads a profile through a
connection at its intervals (ADR-0023). The `sensors` feature adds `serde` and `toml` and
nothing else; the module depends on the core and on no driver.

Profiles declare their address convention. A bare Modbus number such as `40001` is
ambiguous (holding register 1 under the PLC4X convention, wire address 1 or 40001
otherwise), so a profile that uses the `modbus-tcp` scheme must say which convention its
addresses follow in `address_convention` (`plc4x`, `one-based-40001` or `zero-based`, the
names of the Modbus component document), and the driver parses every address under it.
Canonical address text is always one-based, so a `zero-based` address such as
`holding-register:0` is shown as `holding-register:1` in logs and tags. A profile
names one connection scheme and its addresses belong to that scheme's grammar; a device
that is reachable through two schemes has two profile files (decision D17). No named
device profile exists: every profile that ships with Stonecrab is a synthetic reference,
labeled `synthetic`, and describes no real device. A named profile will need a real
register map and its own fixtures.

| Capability | Support level |
| --- | --- |
| Schema types and `SensorProfile::from_toml` (schema versions 1 and 2) | build-tested; fuzzed |
| Semantic validation (`SensorProfile::validate`) and the fixed unit table | build-tested |
| Scaling and quality evaluation (`SensorProfile::measurements`) | build-tested; property-tested |
| Driver integration (`SensorProfile::tags` through `Driver::parse_address`) | simulator-tested |
| Stale tracking (`StaleTracker`) | build-tested |
| Acquisition loop (`Acquisition`), simulator and `modbus-tcp` over the fake transport | simulator-tested |
| Synthetic reference profiles, `sim` variants | simulator-tested |
| Synthetic reference profiles, `modbus-tcp` variants | interoperability-tested |
| Interoperability against an independent server | interoperability-tested |
| Named device profiles | planned |
| Hardware verification | planned |

The synthetic reference profiles (temperature, pressure/flow/level and discrete state)
live in the repository under `profiles/synthetic/`, two files per device, one per scheme,
and are labeled `synthetic`: they describe no real device and are not part of the
published package. The crate's `profile_read` example reads each `sim` profile against
the simulator in the `examples` CI job and each `modbus-tcp` profile against the pymodbus
3.8.6 server in the `interop` job, and every measurement comes back of quality `Good`. That is the evidence
behind the two `tested` rows above: an independent Modbus server served the synthetic
register map. No named device profile exists and no real device has been tried.

## Feature
The module exists only with the `sensors` feature, which brings in `serde` and the `toml`
crate. That includes the TOML loader, `SensorProfile::from_toml`, which is how an
application reads a profile file; the schema types also deserialize with any other
`serde` format.

## Profile format
A document is TOML with a bounded size (64 KiB). Unknown keys are errors at every level,
and an error reports a line and column but never repeats any part of the document.

```toml
id = "synthetic_temperature"
schema_version = 1
validation = "synthetic"        # synthetic | documented | fixture_backed | hardware_verified

[device]                        # optional; every key optional
manufacturer = "Synthetic Manufacturer"

[connection]
scheme = "modbus-tcp"
address_convention = "plc4x"    # declared, never inferred

[connection.options]
default-unit-identifier = "1"

[provenance]
source = "Synthetic reference profile; no real device"
fixtures = []

[[measurements]]
name = "boiler_temperature"     # snake_case ASCII; doubles as the tag id
address = "holding-register:1:INT"
data_type = "INT"               # the driver's own type name, passed through
unit = "Cel"
scaling = [{ divide = 10.0 }, { offset = -40.0 }, { clamp = { min = -40.0, max = 215.0 } }]
range = { min = -40.0, max = 215.0 }
min_interval_ms = 1000          # whole milliseconds
stale_after_ms = 5000
keep_raw = true                 # keep the unscaled typed value, not wire bytes
```

Optional measurement keys are `count` (default 1), `byte_order` (`big_endian` or
`little_endian`), `word_order` (`high_word_first` or `low_word_first`), `scaling`
(`multiply`, `divide`, `offset`, `clamp` and `bit_field` steps, applied in order),
`range`, `status_fields` (`name`, `address`, `bit`, `invert`), `quality_map`
(`bad_when` and `uncertain_when`, lists of status field names), `min_interval_ms`,
`stale_after_ms`, `keep_raw` and, in a schema version 2 document, `value_rules`. Byte and
word order are never inferred: an absent key stays absent. `unit` is optional too: an absent
unit means the unit is unknown and loads as `None` (an empty or blank `unit = ""` is not the
same thing; the validator refuses it).

### Schema version 2: value-matched quality
Version 2 is version 1 plus the `value_rules` key (ADR-0016 addendum of 2026-10-29). A
device that reports a fault as a reserved value of the measurement itself, such as a
controller whose process value reads `0x8003` when the probe is not connected, can say so:

```toml
schema_version = 2
# ...
[[measurements]]
name = "process_value"
address = "holding-register:4096:INT"
data_type = "INT"
scaling = [{ divide = 10.0 }]
range = { min = -200.0, max = 1300.0 }
value_rules = [
    { values = [-32766, -32765], quality = "bad", reason = "temperature not available" },
    { values = [-32764], quality = "uncertain" },
]
```

`values` are integers compared with the *unscaled* value the driver delivered (the signed
16 bit `INT` of `0x8003` is -32765); a float, a Boolean or an unsigned value above `i64::MAX`
never matches. `quality` is `"bad"` or `"uncertain"`, nothing else; `reason` is optional.
The first rule that lists a value applies, and its quality is ranked with the range and
status qualities as below. A version 1 document loads as it always did; `value_rules` in a
version 1 document is refused by `validate` (`ValueRuleNeedsSchema2`), and a rule with no
value is `EmptyValueRule`. Ranges of values are not offered.

## Validation and units
`SensorProfile::validate` returns `Ok(())` or every `ProfileError` it finds, never just the
first, in a fixed order: the connection, then each measurement in document order. Errors
name a measurement by its 0-based index and never repeat any text of the profile. It
checks:

- the address convention: when set it must be `plc4x`, `one-based-40001` or `zero-based`,
  and a `modbus-tcp` connection must set it;
- unique measurement names (names are already `snake_case`, which the loader enforces);
- `count` is 1 (arrays are not supported at alpha);
- scaling steps that can run: finite constants, a non-zero divisor, a clamp with
  `min <= max`, and a bit field of width 1 or more that ends at or before bit 64;
- a unit, when one is stated, that is not empty or blank and is in the fixed unit table (an
  absent unit means unknown and is valid);
- a range, when present, with finite bounds and `min <= max` (equal bounds are valid);
- no two status fields of one measurement on the same address text and bit, and no
  status bit of 64 or more;
- quality mappings that name only the measurement's own status fields;
- value rules only in a schema version 2 profile (`ValueRuleNeedsSchema2`), each listing at
  least one value (`EmptyValueRule`).

Validation is independent of any driver: address text is compared for equality only, and
the driver's `parse_address` validates it in `validate_for` and when `SensorProfile::tags`
builds the tags.

`SensorProfile::validate_for(&driver)` adds the rules that need a driver. It runs
every rule above, then parses each measurement's address with the driver under the
profile's `address_convention` and reports, in document order, `AddressRejected` for an
address the driver refuses and `MissingByteOrder` and `MissingWordOrder` when the parsed
address spans more than one of the protocol's words
(`ProtocolAddress::spans_multiple_words`) and the definition sets no such order. Word
order is never inferred, and the driver, not the `data_type` text, says which values span
words: a Modbus `REAL`, `DINT` or `LREAL` address does, an `INT`, a `WORD` or a coil does
not, and a simulator address never does.

The same pass parses each measurement's status field addresses (`StatusAddressRejected`)
and checks their bits, in field order, against what the driver says the addresses are:

- a status bit lies inside the width of its data (`StatusBitOutOfRange`): bit 0 only for a
  coil or discrete input, below 16 for a `WORD` or `INT`, below 32 for a `DWORD`, below 64
  for an `LWORD` (a bit of 64 or more is refused by `validate` already). A type with no bit
  width, such as a float, is not checked;
- no bit is claimed twice under different spellings (`OverlappingStatusBits`):
  `4x00001:WORD`, `4x0001:WORD`, `400001:WORD` and `holding-register:1:WORD` are one
  address. Addresses are compared as the driver's canonical text, so one register read
  under two data types, or in two units, is two addresses;
- a status bit does not sit inside the bits the measurement itself extracts
  (`StatusBitInBitField`): when the first scaling step is a `bit_field` and the status
  address is the measurement's address, the status bit is not in `[shift, shift + width)`.
  Later `bit_field` steps work on the extracted value and compose, so they raise no
  overlap.

Measurements may still share a status word. The errors of `validate` come first, then those
of the driver, measurement by measurement. `SensorProfile::tags` runs `validate_for` first,
so a Modbus profile that lacks the orders is still refused there. Until 2026-10-28
`validate` applied this rule by Modbus type names; a profile that relied on `validate`
alone to find a missing order must now call `validate_for`.

The unit table is a fixed list of UCUM-style codes with a description each, and there
is no unit arithmetic: nothing converts between units or parses compound expressions.
`Unit::all()` lists the codes in byte order: `%`, `1` (dimensionless), `A`, `Cel`, `Hz`,
`K`, `L`, `L/min`, `Pa`, `V`, `W`, `bar`, `kPa`, `kWh`, `m`, `m3/h`, `mm`, `ms` and `s`.
Matching is exact and case-sensitive.

```rust
use stonecrab::sensors::Unit;

assert!(Unit::is_known("Cel"));
assert_eq!(Unit::description("m3/h"), Some("cubic metre per hour"));
assert!(!Unit::is_known("celsius"));
```

## Tags and measurements
`profile.tags(&driver)` returns the tags to read. The driver's scheme must equal the
profile's `connection.scheme` (otherwise `ProfileError::SchemeMismatch`), the profile must
pass `validate_for`, and every address is parsed by `Driver::parse_address` under the
profile's `address_convention`, so a bare short form such as `40001` parses only under the declared
convention. A measurement becomes one tag whose `TagId` is the measurement name, with the
driver's own type hint and the declared byte and word order. Each status field becomes an
extra tag with the id `<measurement>.<status name>`, for example
`boiler_temperature.open_circuit`. A rejected address is a `ProfileError` that names the
measurement by index and never repeats the address text.

After the read, `profile.measurements(&response, wall_now)` returns one `Measurement` per
definition that the response covers:

- `value` is the scaled value, `raw` the unscaled typed value when the definition sets
  `keep_raw` (and `None` otherwise), `unit` (`None` when the definition states none) and
  `origin` come from the profile.
- `received_at` is the `wall_now` you pass, `received_mono` is the driver's sampling
  instant and `source_time` is the device's own timestamp. It is `None` when the driver
  reports none and is never filled in from another clock.
- `protocol_status` preserves the main item's status, including any raw status bytes.
  A status field read separately never replaces it.

Scaling runs in the declared order with checked arithmetic. An integer stays an integer
through `multiply` and `offset` with an integral constant, through `clamp` with integral
bounds and through `bit_field`; it keeps its own type when the result fits, else becomes
`I64`, else `U64`. `divide`, a fractional constant, or a result beyond 64 bits computes in
`f64`, and a float result is always `F64`. A NaN or infinite input or result, an
unevaluable step, or a failed read gives quality `Bad` and no value.

Quality is the worst of the rules that apply, in the order `Bad`, `Uncertain`, `Unknown`,
`Good`: a value outside `range` is `Uncertain`; a status field in `bad_when` that is set
(after `invert`) is `Bad`, one in `uncertain_when` is `Uncertain`; a status item that is
missing or unreadable is `Unknown`; a value rule that lists the unscaled value is its `Bad`
or `Uncertain`, and when that is the quality the measurement ends up with, its `reason` is
`Measurement::quality_reason`. `Quality::Stale` is never produced here: only the
stale tracker, which knows a value's age, sets it (see below).

For a successful read with protocol `opcua`, the top two status bits also
contribute to quality. The pipeline treats `00` as `Good`, `01` as `Uncertain`
and both `10` and `11` as `Bad`. A usable `Uncertain` value still goes through
scaling. The same rule applies to readable status fields named in the quality
mapping, even when their fault bit is clear. For example, an `Uncertain` status
word with a clear alarm bit makes an otherwise good measurement `Uncertain`.
A set bit listed in `bad_when` still makes it `Bad`. Other protocols' codes
have their own meanings and do not undergo this severity check.

```rust
use stonecrab::sensors::Quality;

assert_eq!(Quality::Uncertain.to_string(), "uncertain");
```

## Acquisition and staleness
`StaleTracker::new(&profile)` retains the last measurement of each name and marks it stale
once its age, the monotonic `now` you pass minus its `received_mono`, is strictly greater
than its `stale_after`: at exactly `stale_after` it is still fresh, and it is stale from
one nanosecond later (`next_expiry` returns that instant). A measurement without
`stale_after` never goes stale. The tracker has no clock and performs no I/O. `record`
retains a measurement that carries a value; a `Bad` measurement without one (a failed
read) erases nothing, so the value read before keeps aging. `expire(now)` returns each
measurement that went stale, once: its `quality` is `Stale`, the quality it was read with is
in `quality_before_stale`, and the value, receipt times, source time and protocol status
are those of the original reading, never a new one. The next reading with a value replaces
it and is fresh.

`Acquisition::new(&profile, &driver, &*connection, &clock, interval)` reads the profile
through a connection. Each measurement is read every `interval`, or every `min_interval`
when the profile sets a longer one: a faster rate is raised, not refused. The first `recv`
reads everything; afterwards the measurements due at the same instant share one read
request, and a measurement is next due one interval after its read started, so a missed
read is never made up in a burst. `recv` returns fresh measurements and stale transitions
(the ones of quality `Stale`), returns a read that failed as a whole as its error and
carries on at the next call, and resolves to `None` once the connection closes or fails.
Nothing is spawned: the loop runs while you await `recv`, and its queue holds at most one
event per measurement. Pass the clock the connection samples with, and one that sleeps
(the testkit's `FakeClock` or the transport's `SystemClock`): on the simulator's
`RealtimeClock` `recv` refuses to wait. Every case is tested on the `FakeClock`, against the
simulator and against the Modbus TCP driver over the fake transport; no device was read.

The parity record is
[docs/parity/sensors.md](https://github.com/TheMadBotterINC/stonecrab/blob/master/docs/parity/sensors.md);
upstream Apache PLC4X has no sensor profile concept, so the format is Stonecrab's own.

```rust
use stonecrab::sensors::{ProfileError, ProfileId, SchemaVersion};

// Identifiers are snake_case ASCII; the same rule names measurements.
assert!(ProfileId::new("synthetic_level").is_ok());
assert!(ProfileId::new("Synthetic Level").is_err());

// Schema versions 1 and 2 exist; a document written for another version is refused.
assert_eq!(SchemaVersion::new(1)?, SchemaVersion::V1);
assert_eq!(SchemaVersion::new(2)?, SchemaVersion::CURRENT);
assert_eq!(SchemaVersion::new(3), Err(ProfileError::IncompatibleSchema { found: 3 }));
# Ok::<(), ProfileError>(())
```

`SensorProfile::from_toml` has a runnable example on its own documentation page.


## Finite continuous profile example

`profile_poll` exercises the published `Acquisition::new` / `recv` API using the same
synthetic bench as `profile_read`. It drives acquisition in the caller task until a
finite deadline, logs measurements and whole-read errors, and explicitly closes the
connection even when acquisition fails. No library API or runtime contract is changed.

```sh
STONECRAB_DURATION_MS=5200 cargo run -p stonecrab --example profile_poll --features full -- --expect-good
```

`STONECRAB_URL` and `STONECRAB_PROFILE` select a Modbus TCP peer and its profile as in
`profile_read`; defaults use the simulator and synthetic temperature profile.
`STONECRAB_INTERVAL_MS` defaults to 1000; `STONECRAB_DURATION_MS` defaults to 5000.
Both are positive integer milliseconds. The duration includes connection setup.
The driver and acquisition share a sleeping `transport::SystemClock`.
The existing acquisition API raises requested rates to each profile's minimum interval.
`--expect-good` requires every configured measurement to be seen, with no read errors
or non-good observations. The summary reports observations, seen measurements and errors;
it does not claim native-subscription loss metrics for demand-driven profile acquisition.
The finite deadline may abandon a read, with the cancellation consequences of `recv`.
Connection options in profiles remain documentary and must be applied explicitly in the
URL. Freshness thresholds, sampling and backpressure follow the published acquisition
contract above, including waiting for an in-flight read to finish before delivery.
The simulator and pymodbus example jobs exercise each synthetic profile continuously.
Hardware verification requires the separate commissioning procedure in the repository.
