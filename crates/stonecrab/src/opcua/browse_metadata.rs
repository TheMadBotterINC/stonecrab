//! Resolve variable metadata one level at a time, using the session's write cache.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-BROWSE-ATTRIBUTES
//! # Compatibility: docs/parity/opcua.md#OPCUA-BROWSE-ITEM

use std::num::NonZeroUsize;
use std::sync::Arc;

use super::attributes::{self, Attributes, WIDTH};
use super::codec::NodeId;
use super::session::Session;
use super::{OpcuaAddress, OpcuaDataType, browse};
use crate::{
    BrowseNode, CancellationToken, Deadline, ErrorKind, Operation, PlcError, PlcValueType, Result,
};

/// Resolve only cache misses. Keep one complete variable together when possible;
/// the shared reader also handles a connection limit below four attributes.
pub(super) async fn enrich(
    session: &Session,
    nodes: &mut [BrowseNode],
    variables: Vec<(usize, NodeId)>,
    capacity: NonZeroUsize,
    deadline: Deadline,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut missing = Vec::new();
    for (index, id) in variables {
        session.lane.check(deadline, cancel)?;
        if let Some(attributes) = attributes::cached(session, &id) {
            attach(nodes, index, Ok(&attributes))?;
        } else {
            missing.push((index, id));
        }
    }
    for group in missing.chunks(capacity.get().div_euclid(WIDTH).max(1)) {
        let queries = group
            .iter()
            .flat_map(|(_, id)| attributes::queries(id))
            .collect::<Vec<_>>();
        let mut values = attributes::read(session, &queries, capacity, deadline, cancel)
            .await?
            .into_iter();
        for (index, id) in group {
            session.lane.check(deadline, cancel)?;
            let fields = values.by_ref().take(WIDTH).collect();
            match attributes::decode(fields, Operation::Browse) {
                Ok(attributes) => {
                    if attach(nodes, *index, Ok(&attributes))? {
                        attributes::remember(session, id.clone(), &attributes, capacity);
                    }
                }
                Err(error) => {
                    attach(nodes, *index, Err(error))?;
                }
            }
        }
    }
    Ok(())
}

/// Return whether these attributes are suitable for the shared write cache.
/// Missing type, rank or access can describe a partial browse result, but a
/// subsequent write must resolve them itself. `ArrayDimensions` may be absent.
fn attach(nodes: &mut [BrowseNode], index: usize, metadata: Result<&Attributes>) -> Result<bool> {
    let node = nodes.get_mut(index).ok_or_else(|| {
        PlcError::new(ErrorKind::Internal, "OPC UA variable outside browse level")
    })?;
    let complete = metadata.as_ref().is_ok_and(|attributes| {
        attributes.data_type.is_some() && attributes.rank.is_some() && attributes.access.is_some()
    });
    match metadata.and_then(|metadata| annotated(node.clone(), metadata)) {
        Ok(enriched) => {
            *node = enriched;
            Ok(complete)
        }
        Err(error) => {
            *node = node.clone().with_error(browse::service_item(error));
            Ok(false)
        }
    }
}

fn annotated(mut node: BrowseNode, metadata: &Attributes) -> Result<BrowseNode> {
    if let Some(id) = metadata.data_type {
        if let Some(suffix) = suffix(id) {
            let text = format!("{};{}", node.address().canonical(), suffix.name());
            node = node
                .with_address(Arc::new(OpcuaAddress::parse(&text)?))
                .with_option("data-type", suffix.name())?;
        } else {
            // Preserve the actual UA type when no legal tag suffix exists. A STRING
            // suffix, for instance, would turn a Guid write into a wire String.
            node = node.with_option("data-type", &format!("ns=0;i={id}"))?;
            node = match id {
                14 | 16 | 17 | 19 | 20 => node.with_type(PlcValueType::String)?,
                15 => node.with_type(PlcValueType::Bytes)?,
                21 => node.with_type(PlcValueType::Struct)?,
                _ => node,
            };
        }
    }
    let access = metadata.access.unwrap_or_default();
    node = node
        .with_readable(access & 1 != 0)
        .with_writable(access & 2 != 0);
    let dimensions = &metadata.dimensions;
    let rank = match metadata.rank {
        Some(-1) => Some(0),
        Some(rank) if rank > 0 => usize::try_from(rank).ok(),
        _ => None,
    };
    if dimensions.is_empty() {
        if let Some(rank) = rank {
            let unknown = [0_u32; BrowseNode::MAX_ARRAY_DIMENSIONS];
            return node.with_array_dimensions(unknown.get(..rank).ok_or_else(|| {
                PlcError::new(
                    ErrorKind::ResourceLimit,
                    "OPC UA array rank exceeds browse limit",
                )
            })?);
        }
        return Ok(node);
    }
    if rank.is_some_and(|r| r != dimensions.len())
        || metadata.rank == Some(-3) && dimensions.len() > 1
    {
        return Err(PlcError::new(
            ErrorKind::MalformedData,
            "OPC UA variable rank contradicts dimensions",
        ));
    }
    node.with_array_dimensions(dimensions)
}

const fn suffix(id: u32) -> Option<OpcuaDataType> {
    Some(match id {
        1 => OpcuaDataType::Bool,
        2 => OpcuaDataType::SInt,
        3 => OpcuaDataType::USInt,
        4 => OpcuaDataType::Int,
        5 => OpcuaDataType::UInt,
        6 => OpcuaDataType::DInt,
        7 => OpcuaDataType::UDInt,
        8 => OpcuaDataType::LInt,
        9 => OpcuaDataType::ULInt,
        10 => OpcuaDataType::Real,
        11 => OpcuaDataType::LReal,
        12 => OpcuaDataType::String,
        13 => OpcuaDataType::DateAndTime,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
