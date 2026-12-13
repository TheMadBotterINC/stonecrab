//! Resolve custom binary structures against the Session that supplied the value.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-READ-STRUCT-RESOLVE
//! # Compatibility: docs/parity/opcua.md#OPCUA-TYPE-EXTENSION-OBJECT

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use super::codec::{
    DataValue, Depth, ExpandedNodeId, ExtensionBody, ExtensionObject, NodeId, QualifiedName,
    Scalar, UaByteString, UaString, VariantValue,
};
use super::generated::browse_description::BrowseDescription;
use super::generated::browse_direction::BrowseDirection;
use super::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use super::generated::read_value_id::ReadValueId;
use super::generated::structure_field::StructureField;
use super::generated::structure_type::StructureType;
use super::session::Session;
use super::{attributes, browse, value};
use crate::{
    CancellationToken, Deadline, ErrorKind, Operation, PlcError, PlcStruct, PlcValue, Result,
};

mod decode;
mod dictionary;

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
        let optional = match structure_type {
            StructureType::StructureTypeStructure => false,
            StructureType::StructureTypeStructureWithOptionalFields => true,
            StructureType::StructureTypeUnion
            | StructureType::StructureTypeUnionWithSubtypedValues
            | StructureType::StructureTypeStructureWithSubtypedValues => {
                return Err(PlcError::new(
                    ErrorKind::Unsupported(Operation::Read),
                    "OPC UA unions and subtyped structure values are unsupported",
                ));
            }
        };
        Ok(Some(Self {
            fields: fields.unwrap_or_default(),
            optional,
        }))
    }

    fn decode(&self, body: &[u8], budget: &mut usize) -> Result<PlcValue> {
        decode::decode(&self.fields, self.optional, body, budget)
    }
}

// Cache only successfully decoded layouts, so the decoder's field, name,
// rank and built-in type bounds apply. Drop unused descriptions before
// retention. A long encoding id can still be decoded without caching it.
const CACHE_ENTRIES: usize = 64;
const MAX_KEY_BYTES: usize = 4096;

#[derive(Default)]
pub(super) struct Cache(Mutex<VecDeque<(NodeId, Arc<Definition>)>>);

impl Cache {
    fn get(&self, encoding: &NodeId) -> Option<Arc<Definition>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(id, _)| id == encoding)
            .map(|(_, def)| Arc::clone(def))
    }

    fn remember(&self, encoding: &NodeId, mut definition: Definition) {
        if encoding.length_in_bytes(Depth::new()).unwrap_or(usize::MAX) > MAX_KEY_BYTES {
            return;
        }
        for field in &mut definition.fields {
            field.description = super::codec::LocalizedText::default();
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|(id, _)| id != encoding);
        if entries.len() >= CACHE_ENTRIES {
            entries.pop_front();
        }
        entries.push_back((encoding.clone(), Arc::new(definition)));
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
        if let Some(definition) = self.session.structures.get(id) {
            return definition.decode(body, budget);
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
        let VariantValue::Scalar(Scalar::ExtensionObject(ExtensionObject {
            body: ExtensionBody::Known(service),
            ..
        })) = self.attribute(&data_type, 23).await?
        else {
            return Ok(None);
        };
        Definition::modern(encoding, *service)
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
pub(super) fn fuzz_decode(
    definition: &[u8],
    body: &[u8],
    xml: bool,
    budget: &mut usize,
) -> Result<PlcValue> {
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
    layout
        .ok_or_else(|| PlcError::new(ErrorKind::NotFound, "no structure definition"))?
        .decode(body, budget)
}

#[cfg(test)]
#[cfg(feature = "testkit")]
mod tests;
