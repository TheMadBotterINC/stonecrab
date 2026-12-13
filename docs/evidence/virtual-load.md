# Concurrent acquisition and recovery on the simulator

On 2026-12-13, the [acquisition tests](../../crates/stonecrab/tests/sensors_acquisition.rs)
passed on macOS arm64 with Rust 1.99.1. Commit `3c4eb63` adds the regression
`virtual_load_recovers_4096_links_without_replaying_writes_or_refreshing_stale_values`.
The full target passed 19 of 19 tests. Nextest also passed this case alone,
and Clippy reported no warnings.

```sh
cargo test --offline --locked --all-features --test sensors_acquisition
cargo nextest run --offline --locked --all-features --test sensors_acquisition virtual_load
cargo clippy --offline --locked --all-features --test sensors_acquisition -- -D warnings
```

## What the assertions checked

One executor polled 64 asynchronous clients on a shared `FakeClock`. Each
client used its own simulated device, with a distinct level range, a fixed
pump state and 1–4 ms of simulated latency. The clock advanced to the next
timer after polling all active clients. Each client went through 64 outages,
then read both tags successfully on its final connection.

| Observation | Total across 64 devices |
| --- | ---: |
| Connections opened and explicitly closed, including the initial 64 | 4,160 |
| Injected link failures followed by caller-initiated reconnects | 4,096 |
| Good level readings, in order and checked against device counters | 8,256 |
| Good pump readings, including those in partially failed batches | 12,352 |
| Bad level results with no value or raw data | 4,096 |
| Stale level notifications retaining the original value and times | 4,096 |
| Contending reads rejected with `Backpressure` | 4,096 |
| Writes reported as `Unknown(TimeoutAfterTransmit)` | 4,096 |
| Applications recorded by the simulated sinks | 4,096 |

After each initial read, the level failed at 100 ms while the pump remained
good. The retained level became stale at 150 ms plus one nanosecond. At
200 ms the next good level had advanced by one and carried a fresh timestamp.
Each missing write acknowledgement left exactly one application in the
device counter. The counter stayed unchanged through reconnect.

After link loss, delivery ended, the connection reported `Disconnected`,
and a probe read failed. No events followed close. The number of pending
clock sleepers matched the number of active clients after each poll, peaked
at 64 and returned to zero. The executor bounds the run at 10,000 polls.

## Limits

The simulator injects the faults in process. The caller opens a new
connection and starts a new acquisition after each failure. This exercises
cooperative concurrency, data quality and write handling under a fixed
schedule. It gives no measurements of memory consumption, real-time
throughput or thread scheduling, and makes no claims about network
transports, automatic reconnect, native subscriptions or physical devices.
