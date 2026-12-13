# Typed browse, native queue and data change checks

Local run on 2026-12-13, macOS arm64, Rust 1.99.1. These results cover
software peers and scripted transports. No physical PLC, serial adapter or
board was used. The released 0.3.0 crate predates the OPC UA driver.

## What changed

- [S113](../adr/0051-opcua-typed-browse.md) enables public browse and typed
  variable readback. The walk resolves attributes across parents at each depth,
  including leaves at the depth limit. Tests cover cache hits, partial failures,
  array shape, child-first filtering, budget accounting and remapped parents.
- [S114](../adr/0052-native-subscription-contract.md) adds the native producer,
  per-tag options, setup refusals, remote loss and a typed stream end. Tests
  cover cancellation, consumer panic, bounded admission and queue drain.
  Polling drivers explicitly reject unsupported native options.
- [S115](../adr/0053-opcua-dedicated-publish.md) exercises a private
  change-of-state producer on one dedicated Session. The public driver still
  reports no native subscription capability. The generated codec has 50 cases.
  All 23 upstream vectors round-trip, including 22 exact byte matches and one
  canonical numeric NodeId. The data change body is decoded. Event bodies
  remain opaque.

## Independent checks

`interop/open62541/interop.sh run` passed all 22 selected tests, the server
self-check and the public read example. Browse reads every variable in the
test namespace, checking supported values and explicit per-item refusals.
The dedicated-session test asks for a counter and a missing tag. It verifies
the missing node status, increasing UInt32 values, both timestamps and zero
reported loss before closing the Session.

`mise run factory` checked six synthetic assets on Modbus TCP, RTU over TCP
and OPC UA. All 19 measurements recovered after a sensor fault and after a
transport outage. Each stale value kept its original receipt time. The factory
Rust clients use browse and polling. A separate Python client verified native
notifications. [Factory checks and reproduction instructions](../../interop/factory/README.md).

The [load test](virtual-load.md) exercises 4,096 link failures across 64
clients. The [simulator](soak/short-2026-12-13/sim.md) and
[pymodbus](soak/short-2026-12-13/pymodbus.md) short soaks passed. The latter
recovered after three restarts. [All 18 fuzz targets](fuzz/2026-12-13-s115.md)
ran at least 60 seconds each. The release-duration soak and fuzz runs remain open.

## Local verification

At `efcd4e7`, `mise run check` passed formatting, strict all-target Clippy,
2,690 nextest cases, 599 doctests, the documentation build and core-only check.
The default nextest selection skipped 97 cases. The 22 open62541 cases ran
separately. `scripts/coverage-gate.sh` passed on the same revision.

The line gate uses the repository's
existing exclusions for generated files, examples, benchmarks and fuzz targets.
No coverage threshold or exclusion changed.

| Component | Lines covered | Coverage | Required |
| --- | ---: | ---: | ---: |
| Core | 7,704 / 7,704 | 100% | 100% |
| Codec | 245 / 245 | 100% | 100% |
| Simulator | 2,307 / 2,307 | 100% | 100% |
| Modbus | 6,699 / 6,699 | 100% | 100% |
| Sensors | 1,852 / 1,852 | 100% | 100% |
| Boards | 511 / 511 | 100% | 100% |
| Handwritten OPC UA | 11,999 / 11,999 | 100% | 100% |
| Transport | 2,819 / 2,855 | 98.74% | 95% |
| Testkit | 5,376 / 5,511 | 97.55% | 90% |

The separate `bash interop/factory/rust-coverage.sh` check covered all 1,066
lines of the three new Rust examples, including their tests. The factory's nine
Python tests covered all 131 statements and 26 branches of the model and server.

The local feature run passed 59 combinations and the locked no-default build.
The package check verified the archive from a fresh Cargo home and matched the
261-file manifest. The generator reproduced both protocols twice with no diff.
The parity check resolved 409 rows. After restoring the published unwind traits
for `Subscription`, all 202 applicable semver checks passed. Dependency checks
passed after the [lockfile updates](../DEPENDENCY_AUDIT.md).
