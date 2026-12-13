//! Ordered `BaseEventType` selections and positional `EventFieldList` decoding.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-OP-SUBSCRIBE-EVENT
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-EVENT-MAPPING

use std::time::Instant;

use super::codec::{
    ExpandedNodeId, ExtensionBody, ExtensionObject, NodeId, QualifiedName, UaString, Variant,
};
use super::generated::content_filter::ContentFilter;
use super::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use super::generated::simple_attribute_operand::SimpleAttributeOperand;
use super::{OpcuaDataType, read, value};
use crate::{
    ConnectionState, Diagnostics, ErrorKind, FailureCategory, ItemError, Operation, PlcError,
    PlcStruct, PlcValue, ReadItem, Result, SubscribeOptions, SubscribeRequest, TagId,
};

/// Resolve both selection syntaxes against the connection's aggregate name budget.
/// Each source already guarantees unique names in declaration order.
pub(super) fn fields(request: &SubscribeRequest, max_bytes: usize) -> Result<Vec<Vec<String>>> {
    let mut remaining = max_bytes;
    let mut selections = Vec::new();
    for tag in request.items() {
        let address = read::address(tag)?;
        let explicit = request
            .options(tag.id())
            .map_or(&[][..], SubscribeOptions::event_fields);
        let names = if explicit.is_empty() {
            checked_names(address.event_field_names(), &mut remaining)?
        } else {
            let names = explicit.iter().map(String::as_str);
            if !address.config().is_empty() && !address.event_field_names().eq(names.clone()) {
                return Err(PlcError::new(
                    ErrorKind::InvalidConfig,
                    "conflicting OPC UA event field selections",
                ));
            }
            checked_names(names, &mut remaining)?
        };
        selections.push(names);
    }
    Ok(selections)
}

fn checked_names<'a>(
    names: impl Iterator<Item = &'a str>,
    remaining: &mut usize,
) -> Result<Vec<String>> {
    let mut fields = Vec::new();
    for name in names {
        if fields.len() >= PlcStruct::MAX_FIELDS || name.len() > TagId::MAX_BYTES {
            return Err(PlcError::new(
                ErrorKind::ResourceLimit,
                "OPC UA event field count or name exceeds its limit",
            ));
        }
        *remaining = remaining.checked_sub(name.len()).ok_or_else(|| {
            PlcError::new(
                ErrorKind::ResourceLimit,
                "OPC UA event field names exceed the connection budget",
            )
        })?;
        fields.push(name.to_owned());
    }
    if fields.is_empty() {
        return Err(PlcError::new(
            ErrorKind::InvalidConfig,
            "an OPC UA event subscription requires at least one selected field per tag",
        ));
    }
    Ok(fields)
}

/// `EventNotifier` applies to the monitored node. Each select clause reads the
/// `Value` attribute of one property of `BaseEventType` in namespace zero.
pub(super) fn filter(names: &[String]) -> ExtensionObject {
    let operands = names
        .iter()
        .map(|name| SimpleAttributeOperand {
            type_definition_id: NodeId::numeric(0, 2041),
            browse_path: Some(vec![QualifiedName {
                namespace_index: 0,
                name: UaString::new(name),
            }]),
            attribute_id: 13,
            index_range: UaString::null(),
        })
        .collect();
    ExtensionObject {
        type_id: ExpandedNodeId::local(NodeId::numeric(0, 727)),
        body: ExtensionBody::Known(Box::new(Service::EventFilter {
            select_clauses: Some(operands),
            where_clause: ContentFilter {
                elements: Some(Vec::new()),
            },
        })),
    }
}

/// Each `EventFieldList` carries values only. A selected `StatusCode` or timestamp
/// belongs to the structure and does not represent metadata for the whole item.
pub(super) fn item(
    tag: TagId,
    names: &[String],
    fields: Vec<Variant>,
    sampled: Instant,
    budget: &mut usize,
) -> ReadItem {
    let outcome = structure(names, fields, budget).map_err(|error| {
        ItemError::new(error.with_diagnostics(Diagnostics {
            operation: Some(Operation::Subscribe),
            connection_state: Some(ConnectionState::Connected),
            category: Some(FailureCategory::Protocol),
            ..Diagnostics::default()
        }))
    });
    ReadItem::new(tag, outcome, sampled)
}

fn structure(names: &[String], fields: Vec<Variant>, budget: &mut usize) -> Result<PlcValue> {
    if names.is_empty() || fields.len() != names.len() {
        return Err(PlcError::new(
            ErrorKind::MalformedData,
            "OPC UA event field count differs from the selection",
        ));
    }
    // Charge the outer Struct and check the minimum cost before allocating
    // its fields. The shared decoder charges every scalar and nested container.
    if names.len() > PlcStruct::MAX_FIELDS || *budget <= names.len() {
        return Err(PlcError::new(
            ErrorKind::ResourceLimit,
            "OPC UA event exceeds the field or value node budget",
        ));
    }
    *budget = budget.saturating_sub(1);
    let mut entries = Vec::with_capacity(names.len());
    for (name, field) in names.iter().zip(fields) {
        let decoded = value::decode(field, OpcuaDataType::Null, budget).map_err(|error| {
            if error.kind() == ErrorKind::Unsupported(Operation::Read) {
                PlcError::new(
                    ErrorKind::Unsupported(Operation::Subscribe),
                    error.to_string(),
                )
                .with_source(error)
            } else {
                error
            }
        })?;
        entries.push((name.clone(), decoded));
    }
    PlcStruct::new(entries).map(PlcValue::Struct)
}

#[cfg(test)]
mod tests;
