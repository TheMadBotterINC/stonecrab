# OPC UA transport faults

Run `mise run interop-opcua-toxi` from the repository root with Docker,
Python 3.9 or later, Rust and cargo-nextest. The job uses the existing
[open62541 image](../open62541/README.md), Toxiproxy 2.13.0 and the
[tshark image](../toxiproxy/tshark/Dockerfile). No hardware is required.
Run this separately from `interop-toxiproxy` because the two jobs use the
same Docker network name, `stonecrab-toxi`.

The peer has no published port. It advertises the main proxy address.
All three host listeners bind to IPv4 loopback.

| Host port | Proxy port | Purpose |
| ---: | ---: | --- |
| 14840 | 15040 | Application session exposed to the fault |
| 14841 | 15041 | Separate read-only client observing the same peer without the fault |
| 18475 | 8474 | Local Toxiproxy control API |

The [eight Rust tests](../../crates/stonecrab/tests/opcua_interop_toxiproxy.rs)
share a disposable peer and run one at a time. The harness checks the
selected test count before running them. Each restart generates a fresh
PKI inside the container. The readiness probe requires an OPC UA
Acknowledge through both proxies before the next session opens.

| Condition | Required observation |
| --- | --- |
| TCP reset | The pending read returns `Disconnected`. A new read on the same handle reconnects. |
| Downstream black hole | A read times out. If removing the fault closes the socket, the client reports the disconnect and reconnects on the next request. |
| 900 ms downstream latency | A long deadline permits the delayed read. A 500 ms deadline expires. The next string read cannot consume the late integer. |
| Sliced traffic in both directions | All 4,000 Int32 values arrive in order across the 8,192-byte chunk boundary. |
| Downstream cut at 8,500 bytes | The partial response ends in `Disconnected`. A string and the entire array read correctly after reconnect. |
| Paused server | A read times out and a different read succeeds after unpause. |
| Killed server with a native subscription | The old stream ends with `Disconnected` and stays ended. A new subscription receives a sample after restart. |
| Lost write reply and server restart | The caller gets `Unknown(TimeoutAfterTransmit)`. The independent client observes the change before restart and the reset value both before and after the original client reconnects. |

## Reproduce the evidence

The CI job `interop-opcua-toxi` calls `interop.sh` with `build`, `start`,
`wait`, `capture`, `tests`, `check`, `evidence` and `stop`. The local `run`
command performs the same steps, collects evidence on failure and removes
the containers and network on exit. If interrupted, use
`interop/opcua-toxi/interop.sh stop` to clean up.

Look in `target/interop-evidence/opcua-toxi/` or the CI artifact
`interop-opcua-toxi-evidence` for the selected tests, results, image
identifiers, container logs, packet capture and `capture-check.txt`.
Set `INTEROP_EVIDENCE_DIR` to an absolute parent directory to relocate
the local evidence.

To check a saved `opcua-toxi.pcap` again, place it in the evidence
directory and run `interop/opcua-toxi/interop.sh replay` with the tshark
image available. This rewrites only `capture-check.txt` and requires no
running proxy or server.

The capture includes only disposable, anonymous SecurityPolicy None
sessions. The capture filter excludes the HTTP control API. tshark checks
for malformed packets and extracts TCP fields. Its three port mappings
treat segments as data so unrelated protocol heuristics cannot interpret
a slice of an array as a new message. The [checker](check_capture.py)
reassembles each direction, validates the plaintext UA TCP headers and
matches complete and deliberately truncated multi-chunk replies to the
peer's bytes. The Rust tests verify the service results. This run makes
no claim about protected channels or physical controllers.

Run `python3 -B interop/opcua-toxi/test_capture.py` to exercise the
checker against synthetic positive and negative cases without Docker.
