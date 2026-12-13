# 0053. Prove data change delivery on a dedicated OPC UA Session

## Decision

Exercise CreateSubscription, CreateMonitoredItems and Publish on an activated
Session before advertising native subscription support. Keep the planner and
producer behind both `test` and `testkit`. The codec, request handle checks and
`subscription-queue-size` parser are compiled with the driver. The public
capabilities and unsupported-operation response stay unchanged.

This stage uses a dedicated Session because a Publish request can receive
notifications for any subscription on its Session. Client handles identify
positions in the original request. Refused items retain their positions and
their status. The producer rejects an unexpected subscription id. Sharing this
producer across subscriptions would risk misrouting a valid reply.

One receiver drives at most one outstanding Publish. Dropping a pending receive
leaves that exchange available to the next receive. No work runs between calls.
The server can revise the publishing period. Only inherited sampling intervals
follow that revision. The Publish deadline uses ten revised intervals.

The producer acknowledges a delivered sequence after its changes enter the
bounded queue. It ignores the list of sequences available for retransmission.
A keep-alive carries no changes and gets no acknowledgement. The sequence
wraps from UInt32 maximum to one. A duplicate or backwards sequence ends the
stream. Forward gaps, server overflow indications and unknown data are counted
separately from local queue loss. No Republish request is made.

## Exit conditions

The test owner closes the Session with subscription deletion enabled. Local
unsubscribe stops delivery. Independent server deletion, cleanup on setup
failure, session-wide routing, channel renewal during receive and lifecycle
coordination with reconnect remain prerequisites for public support.
Cyclic reporting and events have separate acceptance tests in S118.

[ADR-0034](0034-opcua-client-design.md) defines the final client design.
[ADR-0052](0052-native-subscription-contract.md) defines the queue contract.
