# Shared OPC UA subscription checks

Local tests on 2026-12-13 used Rust 1.99.1 on macOS arm64. The
[decision record](../adr/0054-opcua-shared-publish.md) describes the Session
and queue limits. The [public example](../../crates/stonecrab/docs/components/opcua.md#native-change-of-state-subscriptions)
shows how to check refusals and wait for deletion.

## Independent peer

`interop/open62541/interop.sh run` uses a local open62541 v1.5.9 server.
The two subscription tests use anonymous access and SecurityPolicy None.

- The public driver connects and subscribes to a counter and a missing node.
  The accepted item reports increasing values, Good status and both timestamps.
  The other reports BadNodeIdUnknown. Closing the connection ends the stream.
- Three calls to `Connection::subscribe` share a Session. The test receives
  a counter, a fixed integer and ServerStatus.CurrentTime in reverse order
  of registration. It drops the middle subscription and concurrently receives
  both remaining streams past the requested two-second token lifetime. The
  renewal deadline moves forward. Both survivors return zero loss counters
  when explicitly stopped. A direct Publish returns BadNoSubscription before
  CloseSession, confirming that the peer released all three subscriptions.

## Deterministic checks

- A fake clock orders Publish and renewal replies both ways. A Read finishes
  with a dropped receive pending and with a full one-item queue. Both changes
  from the backpressured batch drain with the original receipt time.
- Tests distinguish acknowledgement errors on a prior subscription from data
  arriving for another. They check keep-alives, overflow indications, unknown
  notifications, sequence wrap and gaps, collisions and late replies.
- Cancellation after transmission and before receipt of a subscription ID
  retires the Session. Cancellation during item setup leaves exactly one
  deletion for a later caller. A failed cleanup is observable.
- A lost Publish wakes an existing state watcher on two successive Sessions.
  Queued events drain before the old stream ends. A new subscription uses the
  reconnect policy. No automatic subscription transfer or replay occurs.

## Additional checks and boundaries

`mise run factory` passed on all six simulated devices. The 19 measurements
recovered from a sensor fault and a transport outage. Its Rust acquisition
path uses polling. The native subscription evidence comes from open62541
and the scripted transports above.

The [60-second fuzz run](fuzz/2026-12-13-s117.md) exercised all 18 targets
with 10,518,887 executions and no crash artifacts. Regeneration and its
self-test passed. The service vectors cover all 53 generated cases, including
status changes and deletion. The 23 pinned upstream examples round-trip.

The results cover local software peers. There was no physical device, hosted
CI, release-duration fuzzing, cyclic reporting, event mapping or independent
secure-channel subscription test in this run.

## Local verification

The final implementation through `de24ee9` passed the following local gates.
The default suite skipped 98 cases. The open62541 selection ran separately.

| Check | Result |
| --- | --- |
| `mise run check` | Formatting, strict Clippy, 2,735 nextest cases, 601 doctests, documentation and core-only build passed |
| `interop/open62541/interop.sh run` | Server self-check, 23 selected cases and public read example passed |
| `mise run features` | 59 combinations and the locked no-default build passed |
| `mise run package` | Fresh Cargo home, archive build and 266-file manifest passed |
| `mise run semver` | 202 applicable checks against 0.3.0 passed |
| `mise run parity` | 425 rows resolved and all nine self-tests passed |

`scripts/coverage-gate.sh` passed without changes to thresholds or exclusions.
Intersecting added lines from `git diff --unified=0 ec4a3c6..de24ee9 -- crates/stonecrab/src`
with the LCOV line records yielded 954 instrumented changed lines and zero misses.
This count uses the repository's existing coverage scope, which excludes generated
sources, test files, examples, benchmarks and fuzz targets.

| Component | Lines covered | Coverage | Required |
| --- | ---: | ---: | ---: |
| Core | 7,859 / 7,859 | 100% | 100% |
| Codec | 245 / 245 | 100% | 100% |
| Simulator | 2,307 / 2,307 | 100% | 100% |
| Modbus | 6,699 / 6,699 | 100% | 100% |
| Sensors | 1,852 / 1,852 | 100% | 100% |
| Boards | 511 / 511 | 100% | 100% |
| Handwritten OPC UA | 12,658 / 12,658 | 100% | 100% |
| Transport | 2,817 / 2,855 | 98.67% | 95% |
| Testkit | 5,381 / 5,517 | 97.53% | 90% |
