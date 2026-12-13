# Reading custom OPC UA structures

Local checks on 2026-12-13 used Rust 1.99.1 on macOS arm64.
[ADR-0056](../adr/0056-opcua-structure-reads.md) records the lookup rules.
The [driver guide](../../crates/stonecrab/docs/components/opcua.md#custom-structure-reads)
describes the supported field types and the result when no definition is available.

## Independent server

`interop/open62541/interop.sh run` passed the server self-check, all 26
selected tests and the public Read example. The Linux arm64 image used
open62541 v1.5.9 at `05c2b389b65cc35884eb40d800301af1f3d130cf`.
The custom structure case used an anonymous session with SecurityPolicy None.

The first run exposed a mismatch between the schema's dispatch keys and the
binary encoding IDs used by the server. The client preserved the bytes but
missed a definition the server had supplied. The corrected decoder preserves
the received ID during round trips. It now returns the following fields in
order for both reads of `ns=1;s=structure` on the same Session.

| Field | OPC UA type | Value |
| --- | --- | --- |
| Id | UInt32 | 42 |
| Value | Double | 0.25 |
| Label | String | `sample` |

Both responses carried Good status and source and server timestamps. A
separate 32-tag Read returned the same structure alongside 28 other supported
values. Three unsupported types remained item errors. The browse test also
read back the variable by its returned address even though the custom type
has no built-in Browse type mapping.

This peer exercises three required scalar fields and modern metadata.
It does not establish legacy dictionary interoperability, optional or array
field interoperability, protected structure reads or hardware support.

## Deterministic tests

- A strict scripted peer checks the metadata requests, including the variable
  DataType, the type's DataTypeDefinition and the fallback path through the
  two dictionary references. One successful lookup serves multiple items and
  a later Read. A second Session performs its own lookup. A missing or
  rejected layout can be resolved on a later request.
- A one-millisecond metadata delay advances completion time while preserving
  the sample time of the original batch. Timeout, caller cancellation, close
  and a bad response sequence each end the operation. A temporal conversion
  error affects only its own item.
- The generated parser round-trips 1,024 fields and rejects 1,025 immediately
  after the count even with all the bytes present. Tests cover 63 generated
  cases with positive and truncated vectors and all 23 upstream vectors.
- Both layout sources use one decoder. Its tests cover all 12 supported
  built-ins, arrays, mask boundaries, null and empty values, bad ranks,
  malformed text, truncation, trailing bytes and the shared node budget.
  A rejected nested field names the offending member. Dictionary tests cover
  ambiguous declarations, DTDs, size limits and unsupported layouts.

## Coverage

Both `scripts/coverage-gate.sh` and `mise run branch-coverage` passed
2,807 tests with 101 skipped. The 26 independent server tests ran separately.
The thresholds and exclusions are unchanged.

| Component | Covered lines | Coverage | Required |
| --- | ---: | ---: | ---: |
| Core | 7,859 / 7,859 | 100% | 100% |
| Codec | 245 / 245 | 100% | 100% |
| Simulator | 2,307 / 2,307 | 100% | 100% |
| Modbus | 6,699 / 6,699 | 100% | 100% |
| Sensors | 1,852 / 1,852 | 100% | 100% |
| Boards | 511 / 511 | 100% | 100% |
| Handwritten OPC UA | 13,630 / 13,630 | 100% | 100% |
| Transport | 2,817 / 2,855 | 98.67% | 95% |
| Testkit | 5,381 / 5,517 | 97.53% | 90% |

Intersecting the added lines in `git diff --unified=0 4bb90b3..b205328`
with the line and branch LCOV records gave the following results. The
generator is a separate workspace. Its two runs used `cargo llvm-cov` with
all 53 tests, including the generator fixtures.

| Changed code | Instrumented lines hit | Measured branch outcomes hit |
| --- | ---: | ---: |
| Library | 673 / 673 | 192 / 192 |
| Generator and its tests | 108 / 108 | 18 / 18 |

The library gate excludes generated files, tests, examples, benchmarks and
fuzz targets. The nightly compiler measures Boolean conditions and guards.
It does not count every match arm as a branch. The full handwritten OPC UA
result was 1,711 of 1,738 outcomes (98.45%). The full library result was
3,812 of 3,974 (95.92%).

## Additional checks

The [fuzz smoke run](fuzz/2026-12-13-s119.md) exercised 9,290,308 inputs
across 19 targets, including 546,376 inputs on the new structure target.
Every target exited successfully with zero crash artifacts. Each target
ran for 60 seconds of fuzzing. This is shorter than a release run.

`mise run factory` confirmed recovery of all 19 measurements across six
simulated devices after a transport outage and again after a sensor fault.
The nine Python tests covered all 131 statements and 26 branches. This
checks the existing acquisition path. The custom structure case used
open62541 separately.

| Check | Result |
| --- | --- |
| `mise run check` | Formatting, linting, tests, 603 doctests, warning-free documentation and the core-only build passed |
| Final all-feature suite | 2,807 passed and 101 ignored in Cargo. Both coverage runs also passed 2,807 tests |
| Strict Clippy | All targets passed with all features and with only `opcua` enabled |
| Feature builds | All 59 depth-two combinations and the locked no-default build passed in an isolated checkout |
| Dependency policies | Workspace, fuzz and generator checks passed after updating the yanked `pin-project-lite` pin in the workspace and fuzz lockfiles |
| `mise run package` | The archive built in a fresh Cargo home and matched the reviewed list of 282 files |
| `mise run semver` | All 202 applicable checks against 0.3.0 passed |
| `mise run parity` | 434 implemented or automated-verified rows resolved and all nine self-tests passed |
| `mise run regen` | Two runs per protocol reproduced the checked-in files. The self-test detected all three deliberate changes |
