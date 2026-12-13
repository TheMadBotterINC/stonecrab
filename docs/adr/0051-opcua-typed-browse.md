# 0051. Typed OPC UA browse results

## Decision

Expose the S112 walk through Connection::browse. Reuse the active Session and
the bounded variable-attribute cache shared with writes. Collect newly discovered
variables across parents and pages at the same depth, including depth-limited
leaves. Resolve DataType, ValueRank, ArrayDimensions and AccessLevel together,
splitting on the connection's item limit. Keep a variable's metadata refusal on
that node. Transport failures, cancellation and the original deadline apply to
the entire operation.

Use the existing address grammar for supported built-ins. Preserve a numeric
type identifier when no matching suffix exists. Never grant write access based
on a browse result. AccessLevel describes the server node and the connection
still enforces its own access policy.

Allow a synchronous caller predicate on a browse request. Validate and charge
all nodes before filtering. Visit children before parents, discard rejected
subtrees and rebuild backward parent indices in original order. Keep truncation
visible. A filter cannot save network work or increase the query budget.

## Checks

Exercise the public driver contract, level batching, cache reuse, partial
failures, names, array shape, budgets, filtering and readback. Retain the
existing line coverage gates and the independent open62541 namespace check.
