# OPC UA transport loss and recovery

Three local runs of [the fault suite](../../interop/opcua-toxi/README.md)
on 2026-12-13 passed all eight selected tests in 7.583 s, 8.241 s
and 8.904 s. The client used Rust 1.99.1 on macOS arm64. The
Linux arm64 containers ran open62541 v1.5.9, Toxiproxy 2.13.0 and
Debian tshark 4.4.19-0+deb13u1. All sessions were anonymous with
SecurityPolicy None. The checks did not involve physical controllers
or protected sessions.

## What the client observed

The [integration tests](../../crates/stonecrab/tests/opcua_interop_toxiproxy.rs)
use the public driver, a real clock and loopback sockets. Each test keeps
the original connection handle through the fault. A read with a 500 ms
deadline times out during a black hole, a pause or 900 ms downstream
latency. On a recovered connection a string read must return `stonecrab`.
This distinguishes a fresh reply from the delayed integer response.
A TCP reset or a socket closed partway through a chunk returns
`Disconnected` and schedules a new handshake.

After killing the server with an active native subscription, the receiver
ended with `Some(ErrorKind::Disconnected)`. The next read opened a fresh
session. A new subscription delivered a sample, and the old receiver
remained closed.

### Ambiguous write

An initial confirmed Write populated the variable's metadata cache.
Only downstream traffic on the application proxy was then suppressed.
A second client used an independent proxy to read the same variable.

| Step | Value of `ns=1;s=writable/Int32` |
| --- | ---: |
| Independent read after the initial Write | −123456789 |
| Independent read after the next Write timed out | 192837465 |
| Fresh independent read after server restart | −123456789 |
| First read through the original handle after reconnect | −123456789 |
| Independent read after another request on that handle | −123456789 |

The application received `Unknown(TimeoutAfterTransmit)` without a
device status. The observations establish that the server applied the
write and the driver did not reapply it on reconnect.

## Capture and coverage

All three local captures had zero malformed packets or tshark expert errors.
The checker found exchanges in both directions on all three listeners.
It matched two complete multi-chunk replies byte for byte with the peer's
traffic. A third response reached the application proxy's downstream
socket as exactly 8,500 bytes. The prefix matched the complete peer reply
through part of the second chunk. Both successful array reads verified all
4,000 elements.

The [offline checks](../../interop/opcua-toxi/test_capture.py) exercise
synthetic segments, retransmissions, gaps, corrupt headers, missing traffic
and incorrect cuts. Running the six cases both directly and through
`python3 -m unittest` covered all 196 statements and 82 branch outcomes
across the two Python files, including both entry points.

The full workspace check passed 2,833 tests, 603 doctests, strict Clippy,
formatting, rustdoc and the no-default-features build.
The Rust line gate passed 2,833 tests with 110 skipped. The eight new
cases run separately in Docker. The gate covered all 13,981 handwritten
OPC UA lines, including every measured line of the stack fix below.
Transport (98.74%) and testkit (97.53%) passed their existing thresholds.
Nightly branch coverage was 1,763 of 1,790 (98.49%) for handwritten
OPC UA and 3,863 of 4,026 (95.95%) across the library.

The package built in a fresh Cargo home and matched the 285 reviewed
paths. The parity check resolved all 435 implemented or automatically
verified rows. A local check with a substitute test listing confirmed that
the harness refuses zero, seven or nine selected cases and propagates
listing and runner failures.

## Linux capture regression

The [initial hosted job](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49170714811/job/151260624301)
passed all eight Rust tests but failed the capture check. tshark interpreted
two slices of array data as Q.931 signalling. Explicitly mapping the three
ports to TCP data eliminated the misclassification on the same capture.
Reassembly then correctly rejected the last response, which ended after
only 960 of 7,914 bytes of the final chunk. The client had verified the
entire array before the recorder stopped.

Commit `8ad5204` allows two seconds for the final packets to reach the
recorder. An offline regression test reproduces the incomplete response.
Replaying the original recording still fails as required. Each
[branch run](https://github.com/TheMadBotterINC/stonecrab/actions/workflows/ci.yml?query=branch%3Atest%2Fopcua-s121-transport-faults)
uploads its own `interop-opcua-toxi-evidence` artifact, including the
packet counts and capture.

## Windows regression after the S120 merge

The [first Windows 1.97.1 run](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49168289925/job/151252857385)
overflowed the stack in the existing deep-write test. Commit `a4789e0`
pins the batch operation before passing it through the subscription
pump and allocates the structure lookup separately when needed.
The [replacement run](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49170125187)
passed both Windows toolchains. The regression test still rejects a
100,000-level list and drops an unpolled write on a 128 KiB thread stack.
