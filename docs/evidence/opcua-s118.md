# Cyclic and event subscription checks

Local verification on 2026-12-13 used Rust 1.99.1 on macOS arm64.
[ADR-0055](../adr/0055-opcua-cyclic-events.md) describes the scheduling
and event rules. The driver guide shows how to request
[cyclic reports](../../crates/stonecrab/docs/components/opcua.md#native-cyclic-subscriptions)
and [event fields](../../crates/stonecrab/docs/components/opcua.md#native-event-subscriptions).

## Independent peer

`interop/open62541/interop.sh run` passed the peer self-check, all 25 selected
tests and the public Read example. The local Linux arm64 image used open62541
v1.5.9 at `05c2b389b65cc35884eb40d800301af1f3d130cf`. The two new tests
used the public connection API with anonymous access and SecurityPolicy None.

- `opcua_interop_cyclic_rereports_a_constant_node` requested 250 ms reports
  of an immutable Int32. The first and three repeated reports had value
  `-123456789`, Good status and identical local, source and server times.
- `opcua_interop_event_subscription_receives_the_test_event` received two
  successive events from `ns=1;s=events/Source`. Each structure contained
  Severity (UInt16 500) followed by an en-US Message. The tick number in the
  second message was greater than the first.

Both streams returned zero loss counters on explicit cleanup. These tests
establish delivery against a software server. They do not establish
real-time guarantees, protected subscription behavior or hardware support.

## Deterministic checks

- The injected clock separates sampling, server publishing and local reporting.
  A 25 ms report period stays fixed after the peer revises publishing to 100 ms.
  No tag is emitted before its first value. Reordered changes to two tags
  deliver the latest values in request order through a one-item queue.
  A coalescing queue with exactly one slot per tag preserves both values.
  Repeated reports preserve quality and count an overflow indication only once.
- Cancelling a pending receive releases its timer. A caller that catches a
  downstream panic can resume the stream. An 82 ms delay skips two ticks
  and preserves the next deadline on the original grid. An expired Publish
  ends the stream with `Timeout` before another cached value can be delivered.
- A scripted peer sees the requested event fields in order using address keys,
  per-tag options or matching declarations of both. One Publish for the same
  tag delivers two valid events, an item error and a fourth valid event.
  The test uses Backpressure. Other queue policies can drop or combine items.
- Invalid selections and indexed EventNotifier sources fail before setup.
  Decoder tests cover missing, extra and unsupported fields, nulls, unknown
  handles and field and value budgets. Both public paths issue zero Read
  requests in the scripted tests.

## Coverage and tooling

`scripts/coverage-gate.sh` ran 2,763 tests with 100 skipped. Comparing the
added lines of `git diff --unified=0 7edb73f..05aaba1 -- crates/stonecrab/src`
with the LCOV records found **334 instrumented changed lines, all covered**.
The thresholds and exclusions are unchanged. The line gate measures library
code outside generated sources, test files, benchmarks, examples and fuzz
targets. It does not measure branch coverage.

| Component | Covered lines | Coverage | Required |
| --- | ---: | ---: | ---: |
| Core | 7,859 / 7,859 | 100% | 100% |
| Codec | 245 / 245 | 100% | 100% |
| Simulator | 2,307 / 2,307 | 100% | 100% |
| Modbus | 6,699 / 6,699 | 100% | 100% |
| Sensors | 1,852 / 1,852 | 100% | 100% |
| Boards | 511 / 511 | 100% | 100% |
| Handwritten OPC UA | 12,963 / 12,963 | 100% | 100% |
| Transport | 2,817 / 2,855 | 98.67% | 95% |
| Testkit | 5,381 / 5,517 | 97.53% | 90% |

A separate `mise run branch-coverage` on nightly-2026-10-01 passed the same
2,763 tests. All 64 measured branch outcomes on changed lines were exercised.
Across handwritten OPC UA code the run covered 1,519 of 1,546 outcomes
(98.25%). Across all components it covered 3,621 of 3,782 (95.74%). The
nightly report measures boolean conditions and guards. An ordinary match
arm does not count as a branch. See [ADR-0005](../adr/0005-ci-gates-and-coverage-tiers.md).

The generator reproduced both protocol trees twice and detected all three
deliberate changes in its self-test. Positive and truncated vectors exercise
all 61 generated OPC UA cases. All 23 pinned upstream vectors round-trip,
including one canonicalized numeric NodeId. The [fuzz smoke run](fuzz/2026-12-13-s118.md)
executed 9,660,782 inputs across 18 targets with no crash artifacts. It used
60 seconds per target, shorter than a release run.

`mise run factory` verified six simulated devices. All 19 measurements
recovered after a transport outage and after a sensor fault. The factory
acquisition example uses polling. Its Python plant and server tests covered
131 statements and 26 branches. Native delivery was tested separately above.

## Additional local checks

| Check | Result |
| --- | --- |
| `mise run check` | Formatting, linting, tests, 603 doctests, warning-free documentation and the core-only build passed |
| Final all-feature nextest run | 2,763 passed and 100 skipped. The 25 open62541 cases ran separately |
| Strict Clippy | All targets passed with all features and with only `opcua` enabled |
| Feature builds | All 59 depth-two combinations and the locked no-default build passed |
| `mise run package` | The archive built in a fresh Cargo home and matched all 274 reviewed files |
| `mise run semver` | All 202 applicable checks against 0.3.0 passed |
| `mise run parity` | 431 implemented or automated-verified rows resolved and all nine self-tests passed |
| `mise run regen` | Both protocols matched the pinned inputs and the checked-in generated sources |

The feature builds used the two commands from the `features` task on a
temporary copy of the committed workspace manifests and crate. This isolates
the manifest edits that `cargo hack --no-dev-deps` makes while it runs.
