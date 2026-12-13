# 0055. Drive cyclic reports and event delivery from OPC UA receivers

## Decision

S118 extends the Session and cleanup rules in
[ADR-0054](0054-opcua-shared-publish.md) to all three native subscription
kinds. Each request selects one kind. Data and event sources use Reporting
monitored items, so the driver never has to issue periodic Read requests.
The public request and receiver types stay unchanged.

## Cyclic reports

The server reports changes. The client repeats the latest sample for each
accepted tag on the requested schedule. Sampling, publishing and reporting
can run at different rates. Request the shortest of the reporting period and
explicit sampling intervals for publishing. A revised publishing interval
affects inherited sampling and the Publish deadline. The caller's reporting
period stays fixed.

Each receiver owns one timer on the injected clock. Its first tick is one
period after setup. Other receivers can advance Publish and refresh the
cache while that timer is idle. At a tick, take a snapshot of references to
the latest samples in client handle order under the registry lock. This is
request order, even with refused tags or reordered notifications. Release
the lock before decoding or waiting for queue space. Skip tags that have
never supplied a value. Preserve the original receipt time, protocol status
and device timestamps. Count server overflow on receipt only.

A late receiver skips elapsed ticks and keeps the original time grid. It
does not replay missed batches. Cancelling a pending receive releases the
timer. A subsequent receive can resume the stream. The Session advances
before the timer, so an expired Publish ends the stream even when a cached
sample is available. No worker runs while all callers are idle.

There is one latest sample per accepted handle and at most one unfinished
batch per receiver, in addition to the bounded queue. A batch can retain
previous samples while the cache changes. The wire receive limit applies
to each receive buffer. Total retained sample bytes depend on the number
of tags and the size of their individual values across replies.

## Event delivery

Resolve each tag's selected fields before connecting or creating server
resources. Use the ordered names from its options or the keys in its
address. When both are present, require the same sequence. Reject an empty
selection or indexed event source. Enforce the field count, name length
and aggregate name byte limits.

Monitor EventNotifier with zero sampling interval. Each select clause
addresses the Value of one namespace-zero property of BaseEventType.
The where clause is empty. This subset supports field selection without
exposing a general filter language.

Map each EventFieldList by position into an ordered Struct. Preserve wire
order and offer each event to the queue separately. Backpressure keeps
repeated events for the same tag distinct. DropOldest and CoalesceLatest
remain explicit consumer choices. A field count or conversion failure
belongs to that item. Later events can still be processed. A selected
Time or StatusCode is a field, never metadata for the whole event.

[Verification and limitations](../evidence/opcua-s118.md)
