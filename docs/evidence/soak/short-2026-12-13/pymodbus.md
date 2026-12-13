# Soak run: pymodbus

| Item | Value |
| --- | --- |
| Date (UTC) | 2026-12-13T05:54:21Z |
| Tree | commit `24d360f` |
| Machine | Apple M4 Max, Darwin 27.2.0 arm64 |
| Toolchain | rustc 1.99.1 (58cf8f9c3 2026-10-13) |
| Build | `cargo build --release --locked -p stonecrab --example soak --features full` |
| Command | `scripts/soak.sh --interval 2 --restart-every 25 --period-ms 10 --max-growth-kib 4096 pymodbus 100` |
| Target | `modbus-tcp://127.0.0.1:5021?request-timeout-ms=500`, container from `stonecrab-interop:local`, restarted 3 times |
| Duration | 100 s, one memory sample every 2 s (47 samples) |
| Workload | four tags per read, a 10 ms pause after each read |
| Faults | the container restarted every 25 s (0 for none) |

## Result

| Measure | Value |
| --- | ---: |
| Read calls (total) | 6598 |
| Errors (failed reads, failed items, failed reopens; total) | 5 |
| Reconnects (total) | 3 |
| Read calls / errors in the last quarter | 1477 / 2 |
| RSS minimum / maximum after the warm-up (KiB) | 3280 / 3280 |
| Warm-up, not judged (s) | 20 |
| RSS median of the first / last quarter after the warm-up (KiB) | 3280.0 / 3280.0 |
| Growth (KiB), bound 4096 | 0.0 |
| Least-squares slope after the warm-up (KiB per hour), informational | 0.0 |
| Example exit status | 0 |

**Verdict: PASS, memory stable.** The samples are in `pymodbus.csv`.

A short run: with a bound of 4096 KiB over 100 s only a leak above about 240 MiB an hour fails. The verdict shows that the command works, not that nothing small leaks; the 24 hour run (86400) does.
