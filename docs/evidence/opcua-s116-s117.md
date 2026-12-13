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
