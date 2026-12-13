# Soak run: sim

| Item | Value |
| --- | --- |
| Date (UTC) | 2026-12-13T05:41:35Z |
| Tree | commit `4b90fdd` plus uncommitted changes |
| Machine | Apple M4 Max, Darwin 27.2.0 arm64 |
| Toolchain | rustc 1.99.1 (58cf8f9c3 2026-10-13) |
| Build | `cargo build --release --locked -p stonecrab --example soak --features full` |
| Command | `scripts/soak.sh --interval 3 --period-ms 0 --max-growth-kib 4096 sim 240` |
| Target | `sim://soak` |
| Duration | 240 s, one memory sample every 3 s (80 samples) |
| Workload | four tags per read, a 0 ms pause after each read |
| Faults | one failure step every 5 s (`STONECRAB_SOAK_FAULT_SECS`; 0 for none) |

## Result

| Measure | Value |
| --- | ---: |
| Read calls (total) | 332864416 |
| Errors (failed reads, failed items, failed reopens; total) | 47 |
| Reconnects (total) | 16 |
| Read calls / errors in the last quarter | 90484227 / 11 |
| RSS minimum / maximum after the warm-up (KiB) | 2272 / 2992 |
| Warm-up, not judged (s) | 47 |
| RSS median of the first / last quarter after the warm-up (KiB) | 2976.0 / 2464.0 |
| Growth (KiB), bound 4096 | -512.0 |
| Least-squares slope after the warm-up (KiB per hour), informational | -6610.9 |
| Example exit status | 0 |

**Verdict: PASS, memory stable.** The samples are in `sim.csv`.

A short run: with a bound of 4096 KiB over 240 s only a leak above about 100 MiB an hour fails. The verdict shows that the command works, not that nothing small leaks; the 24 hour run (86400) does.
