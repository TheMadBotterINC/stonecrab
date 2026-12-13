# 0054. Share OPC UA Publish and deletion across a Session

## Decision

S116 and S117 enable native change-of-state subscriptions through
`Connection::subscribe`. The dedicated Session in
[ADR-0053](0053-opcua-dedicated-publish.md) proved the wire format. A server can
answer any Publish with notifications for any subscription on that Session, so
the Session now owns the outstanding request, routing table and acknowledgement
list. [ADR-0052](0052-native-subscription-contract.md) defines the receiver.

## Routing and flow control

Each setup reserves a contiguous range of client handles. Handles start at one
and never repeat on a Session. A refused item keeps its position in that range
and its exact status in `Subscription::refused()`. A new range that would wrap
fails locally. The item limit also bounds the total number of active subscriptions,
setups and subscriptions awaiting deletion.

One pending `recv()` can advance work for every receiver. All waiters can be
woken when a reply arrives. Cancelling a receive unregisters that waiter and
leaves the exchange available to the next caller. Foreground operations can
advance the exchange to release the shared transport. There is no idle task.

The Session keeps at most one Publish outstanding and leaves one pending request
slot for other work. Native admission needs at least two slots. The deadline and
timeout hint use ten times the shortest revised interval. A token renewal due
during Publish runs on the same lane. Both response orders are valid.

Route each response by subscription ID, then resolve the client handle inside
that subscription's accepted range. Match acknowledgement results against the
IDs in the request, independently of the ID in the response. Acknowledge a
sequence only after processing the batch. A keep-alive generates no acknowledgement.
A failed acknowledgement ends its own stream. An unaddressed service fault ends
the streams sharing that Publish. `BadTooManyPublishRequests` reports
`Backpressure`. Unknown notification bodies, sequence gaps and overflow indications
increment independent loss counters.

A full queue can keep one delivery batch pending per receiver and one further
response deferred for the Session. At that bound, additional Publish work waits
for the receiver. Reads can still proceed. A late reply for a subscription
deleted during the exchange is discarded. A foreign ID fails correlation.

## Cleanup and recovery

Dropping a handle or calling `unsubscribe()` stops local delivery immediately.
The next caller drives DeleteSubscriptions. `unsubscribe_and_wait().await`
waits for cleanup and returns the final loss counters or a cleanup error.
An already absent server subscription counts as deleted. CloseSession requests
deletion of all subscriptions.

A failed or cancelled monitored-item setup leaves the known ID for deletion,
even when every item was refused. If a transmitted CreateSubscription loses
its reply, the server ID is unknown. The client retires the Session. It cannot
confirm immediate deletion on a lost connection.

The pump holds a weak reference to connection state. A lost Publish wakes state
watchers and ends existing subscriptions with `Disconnected`. After draining
queued events, callers can check `end_reason()` and subscribe again. The next
operation follows the configured reconnect policy and opens a fresh Session.
There is no automatic resubscription, TransferSubscriptions or Republish.
S118 extends these rules to [cyclic and event subscriptions](0055-opcua-cyclic-events.md).

[Verification and limitations](../evidence/opcua-s116-s117.md)
