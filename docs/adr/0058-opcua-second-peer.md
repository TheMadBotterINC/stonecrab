# 0058. Run shared OPC UA tests against asyncua

## Context

The maintainer approved E20 on 2026-10-30. S122 implements that
[decision](../POST_ALPHA_PLAN.md) on 2026-12-13. A client that works
with one server can still depend on that server's certificate validation
order, identity token policy or timeout revisions. The
[original peer](../../interop/open62541/README.md) uses a C stack.

## Decision

Run Python asyncua 2.1.0 in a disposable container alongside the existing
open62541 job. The jobs share the client assertions, synthetic node
identifiers, values and certificate recipe. The servers implement their
own address spaces and process all requests using their native stacks.
No Python code is linked into Stonecrab. The
[dependency record](../../interop/asyncua/DEPENDENCIES.md) covers the
image digest, hash-locked wheels, native components and license metadata.

## Consequences

Server-specific behavior is explicit in the tests. A rejected application
certificate has a different status and fails at a different step on each
peer. The asyncua username token on an encrypted channel requires explicit
client consent. The test first checks refusal with the default settings.
The driver and its defaults are unchanged.

Maintaining two servers costs an extra Docker job and a separate wheel
review on upgrades. The overlap gives us a way to spot differences with
the same client operations. The Python fixture can exercise a feature
internally before the Rust suite makes any interoperability claim for it.

## Alternatives considered

Keeping only open62541 would leave its behavior as the only live
reference. Eclipse Milo is the stack used by the upstream PLC4X test
server. E20 chose a separate Python implementation for independent
evidence.

## Compliance

The [asyncua job](../../interop/asyncua/README.md) requires full statement
and branch coverage for the two Python peer modules and exactly 12 client
tests. The open62541 job includes those same tests. Both use disposable
credentials. The package check compares the crate with the reviewed file
list. The [S122 evidence](../evidence/opcua-s122.md) records the observed
differences and limits of the checks.
