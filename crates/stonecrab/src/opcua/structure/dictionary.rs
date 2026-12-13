//! Convert the selected legacy `BinarySchema` type to the same field layout used
//! for a modern `DataTypeDefinition`. Never follow imports or resolve entities.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-READ-STRUCT-RESOLVE

use std::collections::{BTreeSet, VecDeque};

use roxmltree::{Document, Node, ParsingOptions};

use super::{Definition, StructureField};
use crate::opcua::codec::{LocalizedText, NodeId, UaString};
use crate::{ErrorKind, Operation, PlcError, PlcStruct, Result, TagId};

const BINARY: &str = "http://opcfoundation.org/BinarySchema/";
const UA: &str = "http://opcfoundation.org/UA/";
const MAX_BYTES: usize = 1_048_576;
const MAX_NODES: u32 = 32_768;

fn malformed() -> PlcError {
    PlcError::new(ErrorKind::MalformedData, "invalid OPC UA binary dictionary")
}

fn limit() -> PlcError {
    PlcError::new(
        ErrorKind::ResourceLimit,
        "OPC UA binary dictionary exceeds a limit",
    )
}

fn unsupported(name: &str) -> PlcError {
    PlcError::new(
        ErrorKind::Unsupported(Operation::Read),
        format!("unsupported OPC UA binary dictionary layout for {name:?}"),
    )
}

fn checked_name(name: &str) -> Result<&str> {
    if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
        return Err(malformed());
    }
    if name.len() > TagId::MAX_BYTES {
        return Err(limit());
    }
    Ok(name)
}

fn document(xml: &[u8]) -> Result<Document<'_>> {
    if xml.len() > MAX_BYTES {
        return Err(limit());
    }
    let text = std::str::from_utf8(xml).map_err(|_error| malformed())?;
    // Limit namespace expansion and per-element attribute comparisons before
    // constructing the DOM. XML forbids a literal '<' inside an attribute.
    if text.matches("xmlns").count() > 64
        || text.split('<').any(|part| part.matches('=').count() > 64)
    {
        return Err(limit());
    }
    Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_NODES,
            ..ParsingOptions::default()
        },
    )
    .map_err(|error| {
        if matches!(error, roxmltree::Error::NodesLimitReached) {
            limit()
        } else {
            malformed()
        }
    })
}

/// Only direct declarations with an exact name in the `BinarySchema` vocabulary
/// describe this type. A missing definition leaves the extension body opaque.
pub(super) fn parse(xml: &[u8], name: &str) -> Result<Option<Definition>> {
    let name = checked_name(name)?;
    let doc = document(xml)?;
    let root = doc.root_element();
    if !root.has_tag_name((BINARY, "TypeDictionary")) {
        return Err(malformed());
    }
    let mut matches = root.children().filter(|node| {
        node.has_tag_name((BINARY, "StructuredType")) && node.attribute("Name") == Some(name)
    });
    let Some(ty) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(malformed());
    }
    if !attributes(root, &["TargetNamespace", "DefaultByteOrder"])
        || root.attribute("DefaultByteOrder").unwrap_or("LittleEndian") != "LittleEndian"
        || ty.attribute("ByteOrder").unwrap_or("LittleEndian") != "LittleEndian"
        || !attributes(ty, &["Name", "ByteOrder", "BaseType"])
    {
        return Err(unsupported(name));
    }
    if let Some(base) = ty.attribute("BaseType")
        && !matches!(
            qualified(ty, base),
            (Some(UA), "ExtensionObject" | "Structure")
        )
    {
        return Err(unsupported(name));
    }
    layout(ty).map(Some)
}

/// Resolve the in-scope prefix, including local shadowing. An extension type
/// called `Int32` is distinct from the `BinarySchema` integer.
fn qualified<'a>(node: Node<'a, '_>, name: &'a str) -> (Option<&'a str>, &'a str) {
    let (prefix, local) = name
        .split_once(':')
        .map_or((None, name), |(p, n)| (Some(p), n));
    (node.lookup_namespace_uri(prefix), local)
}

fn attributes(node: Node<'_, '_>, allowed: &[&str]) -> bool {
    node.attributes()
        .all(|a| a.namespace().is_none() && allowed.contains(&a.name()))
}

fn builtin(name: &str, kind: &str) -> Result<NodeId> {
    let id = match kind {
        "Boolean" => 1,
        "SByte" => 2,
        "Byte" => 3,
        "Int16" => 4,
        "UInt16" => 5,
        "Int32" => 6,
        "UInt32" => 7,
        "Int64" => 8,
        "UInt64" => 9,
        "Float" => 10,
        "Double" => 11,
        "String" => 12,
        _ => return Err(unsupported(name)),
    };
    Ok(NodeId::numeric(0, id))
}

struct Field<'a> {
    name: &'a str,
    kind: &'a str,
    length: Option<&'a str>,
    count: Option<&'a str>,
    switch: Option<&'a str>,
}

impl<'a> Field<'a> {
    fn read(node: Node<'a, '_>, names: &mut BTreeSet<&'a str>) -> Result<Self> {
        if !node.has_tag_name((BINARY, "Field")) {
            return Err(malformed());
        }
        let name = checked_name(node.attribute("Name").ok_or_else(malformed)?)?;
        if !names.insert(name) {
            return Err(malformed());
        }
        let ty = checked_name(node.attribute("TypeName").ok_or_else(malformed)?)?;
        let (Some(BINARY), kind) = qualified(node, ty) else {
            return Err(unsupported(name));
        };
        if !attributes(
            node,
            &["Name", "TypeName", "Length", "LengthField", "SwitchField"],
        ) || node
            .children()
            .any(|n| n.is_element() && !n.has_tag_name((BINARY, "Documentation")))
        {
            return Err(unsupported(name));
        }
        Ok(Self {
            name,
            kind,
            length: node.attribute("Length"),
            count: node.attribute("LengthField"),
            switch: node.attribute("SwitchField"),
        })
    }
}

/// A representable optional mask has one leading bit per optional value in
/// field order, followed by enough reserved bits to complete a `UInt32`.
#[derive(Default)]
struct Mask<'a> {
    bits: u8,
    flags: VecDeque<&'a str>,
}

impl<'a> Mask<'a> {
    fn push(&mut self, field: &Field<'a>) -> Result<()> {
        let width = field
            .length
            .unwrap_or("1")
            .parse::<u8>()
            .map_err(|_error| malformed())?;
        if field.switch.is_some() || width == 0 || self.bits >= 32 {
            return Err(unsupported(field.name));
        }
        self.bits = self.bits.saturating_add(width);
        if field.name.starts_with("Reserved") {
            if self.bits != 32 || self.flags.is_empty() {
                return Err(unsupported(field.name));
            }
        } else if width == 1 {
            self.flags.push_back(field.name);
        } else {
            return Err(unsupported(field.name));
        }
        Ok(())
    }
}

fn layout(ty: Node<'_, '_>) -> Result<Definition> {
    let mut nodes = ty
        .children()
        .filter(|node| node.is_element() && !node.has_tag_name((BINARY, "Documentation")))
        .peekable();
    let mut mask = Mask::default();
    let mut names = BTreeSet::new();
    let mut fields = Vec::new();
    while let Some(node) = nodes.next() {
        let mut field = Field::read(node, &mut names)?;
        if field.count.is_some() {
            return Err(unsupported(field.name));
        }
        if field.kind == "Bit" && fields.is_empty() {
            mask.push(&field)?;
            continue;
        }
        if fields.len() >= PlcStruct::MAX_FIELDS {
            return Err(limit());
        }
        // Only an adjacent signed Int32 count with the same presence bit
        // matches the built-in one-dimensional array encoding.
        let mut value_rank = -1;
        if let Some(array) = nodes.next_if(|n| n.has_attribute("LengthField")) {
            let element = Field::read(array, &mut names)?;
            if element.count != Some(field.name)
                || field.kind != "Int32"
                || field.length.is_some()
                || field.switch != element.switch
            {
                return Err(unsupported(element.name));
            }
            field = element;
            value_rank = 1;
        }
        if field.length.is_some()
            || (field.switch.is_some() && field.switch != mask.flags.pop_front())
        {
            return Err(unsupported(field.name));
        }
        fields.push(StructureField {
            name: UaString::new(field.name),
            description: LocalizedText::default(),
            data_type: builtin(field.name, field.kind)?,
            value_rank,
            array_dimensions: None,
            max_string_length: 0,
            is_optional: field.switch.is_some(),
        });
    }
    if !matches!(mask.bits, 0 | 32) || !mask.flags.is_empty() {
        return Err(malformed());
    }
    Ok(Definition {
        fields,
        optional: mask.bits != 0,
    })
}

#[cfg(test)]
mod tests;
