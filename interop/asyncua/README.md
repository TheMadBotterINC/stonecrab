# A second OPC UA server for Stonecrab

Run the same 12 client tests against Python asyncua 2.1.0 and
[open62541 v1.5.9](../open62541/README.md). Each server runs in its own
container. The Rust client uses real TCP sockets and a monotonic clock.
No controller or host Python installation is required.

## Run locally

From the repository root, with Docker, mise and the project's Rust tools
installed, run either task or both.

```sh
mise run interop-opcua-asyncua
mise run interop-opcua
```

The first command builds the [pinned image](DEPENDENCIES.md), runs the
Python tests without networking, starts the peer and waits for an OPC UA
Acknowledge. It verifies the exact test count before running the Rust
tests serially. Allow at least a minute for the real-time renewal tests.
The second command runs all 28 open62541 tests including these 12.

The asyncua listener is published only on host loopback. If port 4845 is
busy, set `INTEROP_ASYNCUA_PORT=14845` before the first command. The
advertised URL must use that same port. Run one instance per Docker host.
The scripts use fixed container names.

The [CI job](../../.github/workflows/ci.yml) calls [interop.sh](interop.sh)
in steps. To debug a failure, run `build`, `check`, `start`, `wait`, `tests`
and `evidence` in order. Finish with `interop/asyncua/interop.sh stop`.
The combined `run` command always stops the container on exit.

## What is checked

| Client tests | Operations |
| ---: | --- |
| 4 | Anonymous None connection and close, scalar and unknown-node reads, bounded browse with readback, native change-of-state subscription with a missing tag |
| 3 | Basic256Sha256, Aes128_Sha256_RsaOaep and Aes256_Sha256_RsaPss, each in SIGN and SIGN_ENCRYPT with discovery on and off, chunked reads and Int32 write with readback |
| 2 | Username and X.509 logins across all secure combinations, wrong password and untrusted user certificate refusals |
| 1 | Trusted application control followed by an untrusted application with the same server pin |
| 2 | Channel token renewal on one socket under None and all three SIGN_ENCRYPT policies |

The [shared helper](../../crates/stonecrab/tests/support/opcua_interop.rs)
selects the peer via `STONECRAB_INTEROP_OPCUA_PEER`. Each script supplies
its own URI and credentials. On encrypted channels asyncua advertises a
username token with SecurityPolicy None. The test checks that the default
client refuses that token before explicitly opting in for this case.
The username stays inside an encrypted channel. Never use this fixture's
credentials or trust rules in a deployment.

## Peer and evidence

The [server](server.py) uses the [same disposable certificates](../open62541/pki.sh)
and namespace URI as open62541. The [address space](nodes.py) exposes
`ns=1;s=Interop`, 59 variables, the event source and the Fire method.
The counter advances once per second. The Python tests cover binary
representations, structure metadata and event forwarding. See the
[verification record](../../docs/evidence/opcua-s122.md) for the narrower
set of client assertions.

The harness uses normal transport limits and trusts the generated client
application. In-process tests also exercise the following server options.

| Environment setting | Effect |
| --- | --- |
| `OPCUA_TRUST=empty` | Leave the application and user certificate stores empty. The default is `pki`. |
| `OPCUA_ONLY_NONE=1` | Offer only anonymous sessions on the None endpoint. |
| `OPCUA_SMALL_CHUNKS=1` | Limit buffers to 8,192 bytes, messages to 24,576 bytes and chunks per message to four. |

The default evidence directory is `target/interop-evidence/asyncua/`.
Set `INTEROP_EVIDENCE_DIR` to change its parent. The artifact
`interop-opcua-asyncua-evidence` contains the selected tests, nextest
output, Python coverage, server log, image ID and package versions.
Expected credential refusals appear in the server log. The script copies
temporary client keys into a separate directory under `target/interop-pki/`
and removes it on exit. The server key stays in the container.
