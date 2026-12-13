# Writing custom OPC UA structures

Local verification on 2026-12-13 used Rust 1.99.1 on macOS arm64.
[ADR-0057](../adr/0057-opcua-structure-writes.md) describes the decisions.
The [driver guide](../../crates/stonecrab/docs/components/opcua.md#custom-structure-writes)
explains how to supply named fields and interpret the outcomes.

## Independent server

`interop/open62541/interop.sh run` passed all 41 native checks, 27 selected
Rust tests and the public Read example. The Linux arm64 image used open62541
v1.5.9 at `05c2b389b65cc35884eb40d800301af1f3d130cf`.
The [structure test](../../interop/open62541/README.md#s120-custom-structure-writes)
used anonymous access with SecurityPolicy None.

The Rust test opened a fresh read-write connection and called Write first.
It submitted the same value to two variables, with the fields deliberately
reversed. The writable node returned Good. The driver rejected the read-only
node locally with `AccessDenied` and no device status. Readback returned
the following values in declaration order.

| Field | Type | Writable after Write | Read-only after Write | Writable after restore |
| --- | --- | --- | --- | --- |
| Id | UInt32 | 73 | 42 | 42 |
| Value | Double | −3.5 | 0.25 | 0.25 |
| Label | String | `updated 水` | `sample` | `sample` |

The independent C probe also wrote each node's original binary value back
unchanged. The server accepted the writable node and returned
BadUserAccessDenied for the other. These checks cover a modern definition
with three required scalar fields. Protected structure writes and physical
controllers were outside the run.

## Scripted peer and codec

- The peer checks the target's four metadata attributes and the type's
  definition before inspecting the exact WriteRequest. A second write to the
  same variable and a subsequent read reuse the layout. A read-only lookup
  or a successful write to a sibling variable cannot establish write access.
- The legacy case follows the type's Default Binary encoding to its
  description and dictionary. The peer rejects an unexpected read of the
  variable's current value. Separate tests exercise XML and JSON siblings,
  missing and ambiguous targets, continuation cleanup and invalid dictionaries.
- A mixed batch omits an unknown-field item from the wire and sends a valid
  built-in value. A missing required field rejects its item without sending
  a Write. Diagnostics name the offending field and omit its value.
- Timeout, cancellation and close during lookup stop the operation. A bad
  response sequence fails the Session. A lost Write reply gives the sent
  item `Unknown` after exactly one transmission.
- Byte vectors cover all twelve supported built-ins as scalars and array
  members, the presence mask, null and empty values, checked conversions,
  dimensions and length limits. A UInt32 in the test layout takes 14 bytes
  for the complete Variant. A short header or body leaves the budget and
  cache unchanged.

## Coverage

Each of `scripts/coverage-gate.sh` and `mise run branch-coverage` ran 2,833
tests with 102 skipped. The 27 server cases ran separately. No thresholds
or exclusions changed.

| Component | Covered lines | Coverage | Required |
| --- | ---: | ---: | ---: |
| Core | 7,859 / 7,859 | 100% | 100% |
| Codec | 245 / 245 | 100% | 100% |
| Simulator | 2,307 / 2,307 | 100% | 100% |
| Modbus | 6,699 / 6,699 | 100% | 100% |
| Sensors | 1,852 / 1,852 | 100% | 100% |
| Boards | 511 / 511 | 100% | 100% |
| Handwritten OPC UA | 13,982 / 13,982 | 100% | 100% |
| Transport | 2,819 / 2,855 | 98.74% | 95% |
| Testkit | 5,381 / 5,517 | 97.53% | 90% |

Intersecting `git diff --unified=0 ae7b68b..935a28d -- crates/stonecrab/src`
with the LCOV records showed **436 of 436 instrumented changed lines** and
**76 of 76 measured branch outcomes** exercised. The gate excludes tests,
generated sources, examples, benchmarks and fuzz targets. Nightly branch
coverage measures Boolean conditions and guards. The complete handwritten
OPC UA result was 1,763 of 1,790 outcomes (98.49%). The complete library
result was 3,864 of 4,026 (95.98%).

## Additional checks

- `mise run check` passed workspace formatting, Clippy, 2,833 tests,
  603 doctests, strict rustdoc and the no-default-features build.
  The isolated OPC UA Clippy run and all 59 feature combinations through
  depth two passed.
- Regeneration and parity passed their self-tests. All 435 implemented or
  automatically verified rows resolved. Dependency policy passed and all
  202 applicable API compatibility checks passed against 0.3.0.
- `mise run package` built the archive with a fresh Cargo home. Its 285
  paths matched the reviewed list and excluded fixtures and test data.
  The unpacked crate also passed an offline, locked check with only the
  `opcua` feature enabled.
- `mise run factory` passed nine Python tests with 100% statement and
  branch coverage. All 19 measurements on six virtual devices recovered
  from the transport outage and the bad sensor readings. An earlier run
  concurrent with 19 fuzz workers missed the initial observation deadline
  before fault injection. The rerun used the same deadlines after the
  workers exited.
- The standalone structure fuzz target processed a legacy string field
  in bodies of exactly 16 MiB and one and four bytes over that limit.
  The oversized cases checked for `ResourceLimit` and an unchanged node
  budget. Both changed Rust files in the fuzz path passed rustfmt.
  The separate fuzz workspace has pre-existing formatting differences
  in 11 untouched targets.
- The [fuzz smoke run](fuzz/2026-12-13-s120.md) ran all 19 targets for
  60 seconds each. All exited successfully after 9,118,235 executions
  in total, including 516,223 for custom structures. No target left
  a crash artifact.

All checks were local. Hosted CI remains unverified.
