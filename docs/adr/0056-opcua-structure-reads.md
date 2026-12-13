# 0056. Resolve custom binary structures within the OPC UA Read

## Decision

S119 maps a local scalar binary ExtensionObject to the ordered `PlcStruct`
from [ADR-0036](0036-bytes-structures-and-read-metadata.md). A caller can use
the same tag with servers that publish modern metadata, expose a legacy
dictionary or supply only the encoded bytes. The public Read API stays the same.
The resolver runs on the Session that returned the value because namespace
indexes and available definitions can change after reconnection.

## Lookup and cache

1. Skip lookup for bad values and null binary bodies. For a present body,
   check the Session cache by the complete local encoding NodeId.
2. Read the variable's DataType, then the type's DataTypeDefinition. Use a
   [StructureDefinition](https://reference.opcfoundation.org/specs/OPC-10000-3/8.48)
   only if its default encoding matches the body's encoding. A declared base
   type can otherwise describe the wrong bytes.
3. Without a match, follow HasDescription from the encoding. Read the
   description name and follow inverse HasComponent to the dictionary.
   Accept only one unambiguous local target at each step. Select the exact
   named structure from the little-endian BinarySchema dictionary. The
   [OPC UA information model](https://reference.opcfoundation.org/specs/OPC-10000-5/full)
   describes these relationships.
4. If no definition resolves, return `typeId` as the canonical encoding
   NodeId string and `body` as Bytes or Null. This lets an application
   retain a value it cannot yet interpret. A malformed known body or a
   rejected layout produces an item error.

Keep up to 64 successfully decoded layouts in insertion order, dropping
the oldest on overflow. Discard field descriptions and skip caching keys
larger than 4,096 encoded bytes. Do not cache misses. Release the cache
lock before I/O and decoding. A fresh Session starts empty.

## Binary and XML boundaries

The pinned PLC4X schema selects StructureDefinition and StructureField
with keys 101 and 103. The [OPC Foundation NodeIds table](https://raw.githubusercontent.com/OPCFoundation/UA-Nodeset/latest/Schema/NodeIds.csv)
assigns their DefaultBinary encodings 122 and 14844. Translate those two
local namespace-zero IDs for dispatch only. Keep the received ID for
serialization. Custom namespaces with the same numbers stay opaque to the
service codec.

Both metadata sources feed one field decoder. Accept Boolean through String
(built-ins 1 through 12) as scalars or one-dimensional arrays. Enforce the
1,024-field limit and unique names of at most 256 UTF-8 bytes. Validate even
absent optional fields. A UInt32 mask selects at most 32 optional fields.
Preserve null and empty arrays and strings separately. Check counts against
remaining bytes and the shared response budget before reserving storage.
Require exact consumption of the body and charge only successful values.

Reuse `roxmltree` behind the opt-in `opcua` feature. Bound dictionary input
to 1 MiB and 32,768 XML nodes and limit namespace and attribute processing
before parsing. Disable DTDs and never follow imports. Only supported count
and presence fields are folded into the layout.

## Operation semantics

Record sample time at receipt. Include metadata work in completion time.
Keep original quality and device times even when field mapping fails.
Timeout, cancellation, connection close, backpressure and a failed session
lane end the operation. Metadata uses the successful value attempt's deadline
and never triggers replay of the value request.

Nested or enumerated fields and unsupported ranks fail the item with the
field name. Unions, subtyped layouts, arrays of structures and XML bodies
remain unsupported. This decision covers Read only. See the
[verification record](../evidence/opcua-s119.md) for independent and
scripted coverage.
