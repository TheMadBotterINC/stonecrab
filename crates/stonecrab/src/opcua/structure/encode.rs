//! Encode one resolved structure body in declaration order.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-WRITE-STRUCT

use std::collections::{HashMap, HashSet};

use super::{StructureField, decode};
use crate::codec::BoundedWriter;
use crate::opcua::codec::{LITTLE, MAX_STRING_BYTES};
use crate::opcua::write::value::{
    Budget, boolean, double, float, invalid, resource, signed, unsigned,
};
use crate::{ErrorKind, Operation, PlcError, PlcStruct, PlcValue, Result, TagId};

/// The mask precedes the data, so resolve names and presence bits first.
/// Even an omitted optional field must have a valid, unique declaration.
pub(super) fn encode(
    fields: &[StructureField],
    optional: bool,
    value: &PlcStruct,
    budget: &mut Budget,
) -> Result<Vec<u8>> {
    decode::layout(fields, optional)?;
    let mut remaining = *budget;
    remaining.charge_nodes(value.fields().len().saturating_add(1))?;
    let mut supplied = HashMap::new();
    for (name, value) in value.fields() {
        // Overlong names cannot match a declaration. Report them below in
        // caller order without hashing an unbounded input.
        if name.len() <= TagId::MAX_BYTES {
            supplied.insert(name.as_str(), value);
        }
    }

    let mut names = HashSet::new();
    let mut ordered = Vec::new();
    let mut mask = 0_u32;
    let mut bit = 1_u32;
    for field in fields {
        let name = decode::field_name(field)?;
        let kind = decode::builtin(field, name, Operation::Write)?;
        decode::unique(&mut names, name)?;
        let item = supplied.get(name).copied();
        if field.is_optional {
            if item.is_some() {
                mask |= bit;
            }
            bit <<= 1;
        }
        if let Some(item) = item {
            ordered.push((field, kind, item));
        } else if !field.is_optional {
            return Err(field_error("missing required", name));
        }
    }
    if let Some((name, _)) = value
        .fields()
        .iter()
        .find(|(name, _)| name.len() > TagId::MAX_BYTES || !names.contains(name.as_str()))
    {
        return Err(field_error("unknown", name));
    }

    let mut writer = BoundedWriter::new(remaining.remaining_bytes().min(MAX_STRING_BYTES));
    if optional {
        writer.write_u32(mask, LITTLE)?;
    }
    for (field, kind, item) in ordered {
        if field.value_rank == 1 {
            array(&mut writer, field, kind, item, &mut remaining)?;
        } else {
            scalar(&mut writer, kind, item, field.max_string_length)?;
        }
    }
    remaining.charge_bytes(writer.as_slice().len())?;
    *budget = remaining;
    Ok(writer.into_bytes())
}

fn field_error(reason: &str, name: &str) -> PlcError {
    let name = name
        .get(..name.floor_char_boundary(TagId::MAX_BYTES))
        .unwrap_or_default();
    PlcError::new(
        ErrorKind::InvalidDataType,
        format!("OPC UA structure has {reason} field {name:?}"),
    )
}

fn array(
    writer: &mut BoundedWriter,
    field: &StructureField,
    kind: u32,
    value: &PlcValue,
    budget: &mut Budget,
) -> Result<()> {
    if matches!(value, PlcValue::Null) {
        writer.write_i32(-1, LITTLE)?;
        return Ok(());
    }
    let PlcValue::List(values) = value else {
        return Err(invalid());
    };
    budget.charge_nodes(values.len())?;
    let max = field.array_dimensions.as_deref().and_then(<[u32]>::first);
    write_length(writer, values.len(), max.copied().unwrap_or(0))?;
    for element in values {
        scalar(writer, kind, element, field.max_string_length)?;
    }
    Ok(())
}

fn write_length(writer: &mut BoundedWriter, len: usize, max: u32) -> Result<()> {
    if max != 0 && len > usize::try_from(max).unwrap_or(usize::MAX) {
        return Err(invalid());
    }
    writer.write_i32(i32::try_from(len).ok().ok_or_else(resource)?, LITTLE)?;
    Ok(())
}

fn scalar(writer: &mut BoundedWriter, kind: u32, value: &PlcValue, max: u32) -> Result<()> {
    match kind {
        1 => writer.write_u8(u8::from(boolean(value)?))?,
        2 => writer.write_i8(signed(value)?)?,
        3 => writer.write_u8(unsigned(value)?)?,
        4 => writer.write_i16(signed(value)?, LITTLE)?,
        5 => writer.write_u16(unsigned(value)?, LITTLE)?,
        6 => writer.write_i32(signed(value)?, LITTLE)?,
        7 => writer.write_u32(unsigned(value)?, LITTLE)?,
        8 => writer.write_i64(signed(value)?, LITTLE)?,
        9 => writer.write_u64(unsigned(value)?, LITTLE)?,
        10 => writer.write_f32(float(value)?, LITTLE)?,
        11 => writer.write_f64(double(value)?, LITTLE)?,
        // builtin() restricts the remaining case to String. Borrow the text
        // directly so a rejected length never causes a second copy.
        _ => {
            let mut utf8 = [0; 4];
            let text: &str = if let PlcValue::Char(ch) = value {
                ch.encode_utf8(&mut utf8)
            } else if let PlcValue::String(text) = value {
                text
            } else if matches!(value, PlcValue::Null) {
                writer.write_i32(-1, LITTLE)?;
                return Ok(());
            } else {
                return Err(invalid());
            };
            write_length(writer, text.len(), max)?;
            writer.write_bytes(text.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
