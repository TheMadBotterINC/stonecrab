# 0052. Native subscription contract

## Decision

S114 provides the core contracts needed by a future OPC UA Publish producer under
ADR-0034. No driver starts reporting native support here.

Reuse the existing bounded event queue, loss policies and single receiver. The native
constructor reports Native and has no polling interval. Drivers report per-tag setup
refusals on the receiver before returning it. Refusal keys must be unique and the map
is bounded by the original connection item limit. No refusal goes into the event queue.

Expose independent saturating counters for server overflow indications, missing
sequence numbers and unrecognized notifications. Local queue loss remains separate.
An explicit producer end records a typed reason and drops the sender. Consumers drain
already queued events before None, then can inspect the terminal reason. Normal sender
drop leaves the reason unset. No background work, automatic replay or resubscription.

Native tag options are separate from the tag vector so existing requests keep their
order and shape. A polling driver must reject unsupported options explicitly.

## Validation

Exercise the native producer without a protocol or executor. Cover bounded setup,
partial admission, pending consumers, local and remote loss, saturation, terminal
ordering and cancellation. Retain all existing polling behavior and coverage gates.
