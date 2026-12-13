# 0057. Stage custom OPC UA structures by field name

## Decision

S120 extends the [staged Write](0038-staged-opcua-writes.md) to a whole
scalar `PlcValue::Struct`. The caller supplies a variable address and
named fields. This uses the layout rules and Session cache introduced in
[ADR-0056](0056-opcua-structure-reads.md). The API needs no additional
type registry or public wire identifiers.

## Establish the target

The first application operation on a Session can be a Write. Reading the
current value would require read access, add a round trip and make a null
value unusable as a source of type information. Instead, resolve metadata
within the same deadline and cancellation scope as the pending Write.

1. Enforce the connection's access policy before I/O. The request builder
   checks type hints, including the List hint on ranged tags. The driver
   stages structure writes only for an unqualified Value attribute.
2. On a cache miss, read DataType, ValueRank, ArrayDimensions and AccessLevel
   in groups that respect the request item limit. Retain the complete custom
   DataType NodeId. Apply the same scalar shape and access checks as ordinary
   writes. An explicit read-only bitmask rejects that item.
3. Prefer the declared type's [StructureDefinition](https://reference.opcfoundation.org/specs/OPC-10000-3/8.48).
   Its DefaultEncodingId supplies the binary envelope ID. Require nonzero
   namespaces for both the custom type and the encoding. This excludes null
   and the namespace-zero service identifiers from this path.
4. Without a structure definition, follow the type's
   [HasEncoding references](https://reference.opcfoundation.org/specs/OPC-10000-3/5.8.3).
   Require one local Object with the namespace-zero browse name
   `Default Binary`. XML and JSON siblings may coexist. Limit discovery to
   one complete page of eight references. Release any continuation and
   refuse the item when uniqueness cannot be established. Follow the
   encoding's description to the legacy dictionary using the S119 limits.

Read lookups use the encoding ID. A write lookup additionally requires the
exact variable ID previously checked on this Session. Cache a layout only
after successful field validation and encoding. Neither a read of that
variable nor a write to another variable of the same type satisfies this
check. The cache retains up to 64 layouts in insertion order. Both keys
must fit the 4,096-byte encoded key limit. The server still decides the
outcome of every transmitted item.

## Encode and send

Validate the complete declaration, including absent optional fields.
Match exact names and emit fields in declaration order. Only optional
members may be absent. For optional layouts, write the UInt32 presence
mask first. A supplied null string or array is present and carries a
length of −1. Empty strings and lists have length zero.

Use the existing checked numeric conversions for the twelve supported
built-ins and their one-dimensional arrays. Check declared dimensions
and string bounds. Reserve the Variant and ExtensionObject headers, body
and all value nodes against a temporary copy of the batch budget. Commit
the charges only on success. The body is also limited to 16 MiB.

Missing or unexpected names reject the individual item. An unresolved
layout never licenses sending opaque caller-supplied bytes. Nested and
enumerated members, unions, structure arrays and multidimensional fields
remain unsupported. This change covers writes only. Notification mapping
is unchanged.

Eligible items share one ordinary Write. Merge local rejections and device
statuses in request order. A timeout or cancellation while resolving
metadata ends the operation before transmission. A lost reply after
possible transmission leaves the sent items `Unknown` without replay.
See the [verification record](../evidence/opcua-s120.md).
