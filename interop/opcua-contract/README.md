# OPC UA driver contract

Run `mise run interop-opcua-contract` from the repository root with Docker
and the project's Rust tools. This job exercises the public
[ContractSuite](../../crates/stonecrab/src/testkit/contract.rs) against
[open62541](../open62541/README.md) on host loopback port 14846 and
[asyncua](../asyncua/README.md) on port 14847. It selects one ignored
[integration test](../../crates/stonecrab/tests/opcua_contract.rs) by
exact name, then runs it once per server. The images use the existing
pinned recipes and the same synthetic address space.

The job starts one disposable container at a time. Each server advertises
only SecurityPolicy None. The client writes to the test variable
`ns=1;s=writable/Int32`, reads the counter and a missing node, and browses
`ns=1;s=Interop`. The probe waits for an OPC UA Acknowledge. No credentials
leave the container. On exit, the script collects logs and removes the
container it started.

Each report must pass 16 cases with zero failures. The test identifies
all 19 skips by name and requires a reason for each. Eleven cases target
different capabilities or polling subscriptions. Eight require injected
faults, including a lost write reply. The ordinary scripted test exercises
those eight under deterministic time. The [transport suite](../opcua-toxi/README.md)
adds real faults, and the [shared peer suite](../asyncua/README.md)
checks protected sessions and native notifications separately.

Reports, image IDs, server logs and the one selected test name are in
`target/interop-evidence/opcua-contract/` or under `INTEROP_EVIDENCE_DIR`
if set. The `interop-opcua-contract` job uploads them as
`interop-opcua-contract-evidence`. The reports include socket opens,
frames and bytes sent through the driver's TCP factory. Local rejections
must leave the I/O counter unchanged.
