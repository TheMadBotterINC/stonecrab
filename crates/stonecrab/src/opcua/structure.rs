//! Resolve custom binary structures on the Session performing the Read or Write.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-WRITE-STRUCT
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-READ-STRUCT-RESOLVE
//! # Compatibility: docs/parity/opcua.md#OPCUA-TYPE-EXTENSION-OBJECT

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use super::codec::{
    DataValue, Depth, ExpandedNodeId, ExtensionBody, ExtensionObject, NodeId, QualifiedName,
    Scalar, UaByteString, UaString, Variant, VariantValue,
};
use super::generated::browse_description::BrowseDescription;
use super::generated::browse_direction::BrowseDirection;
use super::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use super::generated::read_value_id::ReadValueId;
use super::generated::structure_field::StructureField;
use super::generated::structure_type::StructureType;
use super::session::Session;
use super::write::value::{Budget, check_access, check_shape};
use super::{OpcuaAddress, attributes, browse, value};
use crate::{
    CancellationToken, Deadline, ErrorKind, Operation, PlcError, PlcStruct, PlcValue, Result,
};

mod decode;
mod dictionary;
mod encode;

#[derive(Debug)]
struct Definition {
    fields: Vec<StructureField>,
    optional: bool,
}

impl Definition {
    fn modern(encoding: &NodeId, service: Service) -> Result<Option<Self>> {
        let Service::StructureDefinition {
            default_encoding_id,
            structure_type,
            fields,
            ..
        } = service
        else {
            return Ok(None);
        };
        // A variable may report a base type, or the peer may be advertising
        // another encoding. Only the exact binary encoding describes this body.
        if default_encoding_id != *encoding {
            return Ok(None);
        }
        Self::from_fields(structure_type, fields, Operation::Read).map(Some)
    }

    fn from_fields(
        structure_type: StructureType,
        fields: Option<Vec<StructureField>>,
        operation: Operation,
    ) -> Result<Self> {
        let optional = match structure_type {
            StructureType::StructureTypeStructure => false,
            StructureType::StructureTypeStructureWithOptionalFields => true,
            StructureType::StructureTypeUnion
            | StructureType::StructureTypeUnionWithSubtypedValues
            | StructureType::StructureTypeStructureWithSubtypedValues => {
                return Err(PlcError::new(
                    ErrorKind::Unsupported(operation),
                    "OPC UA unions and subtyped structure values are unsupported",
                ));
            }
        };
        Ok(Self {
            fields: fields.unwrap_or_default(),
            optional,
        })
    }

    fn decode(&self, body: &[u8], budget: &mut usize) -> Result<PlcValue> {
        decode::decode(&self.fields, self.optional, body, budget)
    }
}

// A successful read proves the encoding, but never proves a variable is writable.
// Only a write lookup may associate an exact, checked target with a layout.
pub(super) struct Layout {
    encoding: NodeId,
    definition: Definition,
    writable: Option<NodeId>,
}

impl Layout {
    fn new(encoding: NodeId, mut definition: Definition, writable: Option<NodeId>) -> Self {
        for field in &mut definition.fields {
            field.description = super::codec::LocalizedText::default();
        }
        Self {
            encoding,
            definition,
            writable,
        }
    }
}

const CACHE_ENTRIES: usize = 64;
const MAX_KEY_BYTES: usize = 4096;

#[derive(Default)]
pub(super) struct Cache(Mutex<VecDeque<Arc<Layout>>>);

impl Cache {
    fn get(&self, encoding: &NodeId) -> Option<Arc<Layout>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|entry| entry.encoding == *encoding)
            .cloned()
    }

    fn writable(&self, variable: &NodeId) -> Option<Arc<Layout>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|entry| entry.writable.as_ref() == Some(variable))
            .cloned()
    }

    fn remember(&self, encoding: &NodeId, definition: Definition) {
        self.insert(Arc::new(Layout::new(encoding.clone(), definition, None)));
    }

    fn insert(&self, layout: Arc<Layout>) {
        if std::iter::once(&layout.encoding)
            .chain(layout.writable.as_ref())
            .any(|id| id.length_in_bytes(Depth::new()).unwrap_or(usize::MAX) > MAX_KEY_BYTES)
        {
            return;
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|entry| Arc::ptr_eq(entry, &layout)) {
            return;
        }
        entries.retain(|entry| entry.encoding != layout.encoding);
        if entries.len() >= CACHE_ENTRIES {
            entries.pop_front();
        }
        entries.push_back(layout);
    }

    /// Reserve the complete scalar envelope in a temporary budget. A local
    /// rejection consumes no capacity and never primes the Session cache.
    pub(super) fn encode(
        &self,
        layout: Arc<Layout>,
        value: &PlcStruct,
        budget: &mut Budget,
    ) -> Result<Variant> {
        let mut remaining = *budget;
        // Variant discriminator, NodeId, binary tag and Int32 length.
        let size = layout.encoding.length_in_bytes(Depth::new())?;
        remaining.charge_bytes(size.saturating_add(6))?;
        let body = encode::encode(
            &layout.definition.fields,
            layout.definition.optional,
            value,
            &mut remaining,
        )?;
        let object = ExtensionObject {
            type_id: ExpandedNodeId::local(layout.encoding.clone()),
            body: ExtensionBody::Raw(UaByteString::new(body)),
        };
        self.insert(layout);
        *budget = remaining;
        Ok(Variant::scalar(Scalar::ExtensionObject(object)))
    }
}

pub(super) struct Resolver<'a> {
    pub(super) session: &'a Session,
    pub(super) deadline: Deadline,
    pub(super) cancel: &'a CancellationToken,
}

/// Only raw binary values of readable items trigger metadata requests.
pub(super) fn binary(data: &DataValue) -> Option<(&ExpandedNodeId, &UaByteString)> {
    if data.status.unwrap_or_default().0 & 0x8000_0000 != 0 {
        return None;
    }
    let VariantValue::Scalar(Scalar::ExtensionObject(ExtensionObject {
        type_id,
        body: ExtensionBody::Raw(bytes),
    })) = &data.value.as_ref()?.value
    else {
        return None;
    };
    Some((type_id, bytes))
}

impl Resolver<'_> {
    pub(super) async fn read(
        &self,
        variable: &NodeId,
        encoding: &ExpandedNodeId,
        bytes: &UaByteString,
        budget: &mut usize,
    ) -> Result<PlcValue> {
        if encoding.namespace_uri.is_some() || encoding.server_index.is_some() {
            return Err(PlcError::new(
                ErrorKind::Unsupported(Operation::Read),
                "non-local OPC UA structure encoding",
            ));
        }
        let id = &encoding.node_id;
        let Some(body) = bytes.as_bytes() else {
            return opaque(id, bytes, budget);
        };
        if let Some(layout) = self.session.structures.get(id) {
            return layout.definition.decode(body, budget);
        }
        let definition = if let Some(modern) = self.modern(variable, id).await? {
            modern
        } else if let Some(legacy) = self.legacy(id).await? {
            legacy
        } else {
            return opaque(id, bytes, budget);
        };
        let value = definition.decode(body, budget)?;
        self.session.structures.remember(id, definition);
        Ok(value)
    }

    async fn modern(&self, variable: &NodeId, encoding: &NodeId) -> Result<Option<Definition>> {
        let VariantValue::Scalar(Scalar::NodeId(data_type)) = self.attribute(variable, 14).await?
        else {
            return Ok(None);
        };
        let Some(service) = self.type_definition(&data_type).await? else {
            return Ok(None);
        };
        Definition::modern(encoding, service)
    }

    async fn type_definition(&self, data_type: &NodeId) -> Result<Option<Service>> {
        let VariantValue::Scalar(Scalar::ExtensionObject(ExtensionObject {
            body: ExtensionBody::Known(service),
            ..
        })) = self.attribute(data_type, 23).await?
        else {
            return Ok(None);
        };
        Ok(Some(*service))
    }

    pub(super) async fn write_layout(
        &self,
        variable: &NodeId,
        address: &OpcuaAddress,
        capacity: NonZeroUsize,
    ) -> Result<Arc<Layout>> {
        if let Some(layout) = self.session.structures.writable(variable) {
            return Ok(layout);
        }
        let queries = attributes::queries(variable);
        let values =
            attributes::read(self.session, &queries, capacity, self.deadline, self.cancel).await?;
        let (data_type, metadata) = attributes::structure(values)?;
        check_shape(&[], address, &metadata)?;
        check_access(&metadata)?;
        let (encoding, definition) = if let Some(Service::StructureDefinition {
            default_encoding_id,
            structure_type,
            fields,
            ..
        }) = self.type_definition(&data_type).await?
        {
            (
                default_encoding_id,
                Definition::from_fields(structure_type, fields, Operation::Write)?,
            )
        } else {
            let encoding =
                browse::binary_encoding(self.session, &data_type, self.deadline, self.cancel)
                    .await?
                    .ok_or_else(unresolved)?;
            let definition = self
                .legacy(&encoding)
                .await
                .map_err(write_error)?
                .ok_or_else(unresolved)?;
            (encoding, definition)
        };
        // The namespace-zero IDs include null and the standard service cases.
        if encoding.namespace == 0 {
            return Err(unresolved());
        }
        Ok(Arc::new(Layout::new(
            encoding,
            definition,
            Some(variable.clone()),
        )))
    }

    async fn legacy(&self, encoding: &NodeId) -> Result<Option<Definition>> {
        // Encoding --HasDescription--> description <--HasComponent-- dictionary.
        let Some(description) = self
            .related(encoding, 39, BrowseDirection::BrowseDirectionForward)
            .await?
        else {
            return Ok(None);
        };
        let VariantValue::Scalar(Scalar::String(name)) = self.attribute(&description, 13).await?
        else {
            return Ok(None);
        };
        let Some(Ok(name)) = name.text() else {
            return Ok(None);
        };
        let Some(dictionary) = self
            .related(&description, 47, BrowseDirection::BrowseDirectionInverse)
            .await?
        else {
            return Ok(None);
        };
        let VariantValue::Scalar(Scalar::ByteString(UaByteString(Some(xml)))) =
            self.attribute(&dictionary, 13).await?
        else {
            return Ok(None);
        };
        dictionary::parse(&xml, name)
    }

    async fn related(
        &self,
        source: &NodeId,
        relation: u32,
        direction: BrowseDirection,
    ) -> Result<Option<NodeId>> {
        let description = BrowseDescription {
            node_id: source.clone(),
            browse_direction: direction,
            reference_type_id: NodeId::numeric(0, relation),
            include_subtypes: false,
            node_class_mask: 2, // Variable
            result_mask: 3,     // ReferenceTypeId and IsForward
        };
        browse::related(self.session, description, self.deadline, self.cancel).await
    }

    async fn attribute(&self, node: &NodeId, attribute_id: u32) -> Result<VariantValue> {
        let query = ReadValueId {
            node_id: node.clone(),
            attribute_id,
            index_range: UaString::null(),
            data_encoding: QualifiedName::default(),
        };
        let values = attributes::read(
            self.session,
            &[query],
            NonZeroUsize::MIN,
            self.deadline,
            self.cancel,
        )
        .await?;
        Ok(values
            .into_iter()
            .find(|data| data.status.unwrap_or_default().0 & 0xc000_0000 == 0)
            .and_then(|data| data.value)
            .unwrap_or_default()
            .value)
    }
}

fn unresolved() -> PlcError {
    PlcError::new(
        ErrorKind::Unsupported(Operation::Write),
        "OPC UA custom structure has no usable binary encoding or definition",
    )
}

fn write_error(error: PlcError) -> PlcError {
    if error.kind() == ErrorKind::Unsupported(Operation::Read) {
        return PlcError::new(ErrorKind::Unsupported(Operation::Write), error.to_string())
            .with_source(error);
    }
    error
}

fn opaque(encoding: &NodeId, bytes: &UaByteString, budget: &mut usize) -> Result<PlcValue> {
    let remaining = budget.checked_sub(3).ok_or_else(|| {
        PlcError::new(
            ErrorKind::ResourceLimit,
            "OPC UA opaque value exceeds the node budget",
        )
    })?;
    let id = value::node_text(encoding.clone())?;
    let body = bytes.0.clone().map_or(PlcValue::Null, PlcValue::Bytes);
    PlcStruct::new(vec![
        ("typeId".to_owned(), PlcValue::String(id)),
        ("body".to_owned(), body),
    ])
    .map(|fields| {
        *budget = remaining;
        PlcValue::Struct(fields)
    })
}

#[cfg(fuzzing)]
fn fuzz_layout(definition: &[u8]) -> Result<Definition> {
    let xml = definition
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(definition)
        .trim_ascii_start()
        .starts_with(b"<");
    let layout = if xml {
        dictionary::parse(definition, "Reading")?
    } else {
        let mut reader = crate::codec::BoundedReader::new(definition);
        let service = Service::parse(&mut reader, Depth::new(), 101)?;
        reader.expect_eof()?;
        let Service::StructureDefinition {
            ref default_encoding_id,
            ..
        } = service
        else {
            return Err(PlcError::new(
                ErrorKind::MalformedData,
                "expected StructureDefinition",
            ));
        };
        Definition::modern(&default_encoding_id.clone(), service)?
    };
    layout.ok_or_else(|| PlcError::new(ErrorKind::NotFound, "no structure definition"))
}

#[cfg(fuzzing)]
pub(super) fn fuzz_decode(definition: &[u8], body: &[u8], budget: &mut usize) -> Result<PlcValue> {
    fuzz_layout(definition)?.decode(body, budget)
}

#[cfg(fuzzing)]
pub(super) fn fuzz_encode(definition: &[u8], value: &PlcStruct, bytes: usize) -> Result<Vec<u8>> {
    let layout = fuzz_layout(definition)?;
    encode::encode(
        &layout.fields,
        layout.optional,
        value,
        &mut Budget::new(bytes),
    )
}

#[cfg(test)]
#[cfg(feature = "testkit")]
mod tests;
