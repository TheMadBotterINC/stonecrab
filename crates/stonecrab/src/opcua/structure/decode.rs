//! Decode the binary body of a resolved custom structure in declaration order.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-READ-STRUCT-DECODE
//! # Compatibility: docs/parity/opcua.md#OPCUA-READ-STRUCT-NESTED

use std::collections::HashSet;

use super::StructureField;
use crate::codec::{BoundedReader, ParseError};
use crate::opcua::codec::{Identifier, LITTLE, MAX_STRING_BYTES};
use crate::{ErrorKind, Operation, PlcError, PlcStruct, PlcValue, Result, TagId};

/// A field costs at least one byte and one value node when present. Charge
/// only complete structures to the response, as with ordinary `Variant` arrays.
pub(super) fn decode(
    fields: &[StructureField],
    optional: bool,
    body: &[u8],
    budget: &mut usize,
) -> Result<PlcValue> {
    let optional_count = layout(fields, optional)?;
    let mut reader = BoundedReader::new(body);
    let mut mask = optional_mask(&mut reader, optional, optional_count)?;
    let present = fields
        .len()
        .saturating_sub(optional_count)
        .saturating_add(usize::try_from(mask.count_ones()).unwrap_or(usize::MAX));
    let available = (*budget).min(PlcStruct::MAX_NODES);
    let mut left = available
        .checked_sub(present.saturating_add(1))
        .ok_or_else(|| limit("field node budget exceeded"))?;

    let mut names = HashSet::new();
    let mut entries = Vec::new();
    for field in fields {
        let name = field_name(field)?;
        let kind = builtin(field, name, Operation::Read)?;
        // A variable-width field may have consumed more than its minimum.
        // Check again before growing either collection.
        check_count(
            "structure fields",
            present.saturating_sub(entries.len()),
            reader.remaining(),
        )?;
        unique(&mut names, name)?;
        if field.is_optional {
            let absent = mask & 1 == 0;
            mask >>= 1;
            if absent {
                continue;
            }
        }
        let value = if field.value_rank == 1 {
            array(&mut reader, field, kind, &mut left)?
        } else {
            scalar(&mut reader, kind, field.max_string_length)?
        };
        entries.push((name.to_owned(), value));
    }
    reader.expect_eof()?;
    PlcStruct::new(entries).map(|value| {
        *budget = budget.saturating_sub(available.saturating_sub(left));
        PlcValue::Struct(value)
    })
}

/// Check the declaration limits before building either a read or a write body.
pub(super) fn layout(fields: &[StructureField], optional: bool) -> Result<usize> {
    if fields.len() > PlcStruct::MAX_FIELDS {
        return Err(limit("too many fields"));
    }
    let count = fields.iter().filter(|field| field.is_optional).count();
    if !optional && count != 0 {
        return Err(malformed("optional field without a mask"));
    }
    if count > 32 {
        return Err(limit("too many optional fields for a UInt32 mask"));
    }
    Ok(count)
}

fn optional_mask(reader: &mut BoundedReader<'_>, optional: bool, count: usize) -> Result<u32> {
    if !optional {
        return Ok(0);
    }
    let mask = reader.read_u32(LITTLE)?;
    if mask
        .checked_shr(u32::try_from(count).unwrap_or(u32::MAX))
        .unwrap_or(0)
        != 0
    {
        return Err(malformed("unknown optional mask bits"));
    }
    Ok(mask)
}

pub(super) fn unique<'a>(names: &mut HashSet<&'a str>, name: &'a str) -> Result<()> {
    if !names.insert(name) {
        return Err(malformed("duplicate field name"));
    }
    Ok(())
}

pub(super) fn field_name(field: &StructureField) -> Result<&str> {
    let Some(Ok(name)) = field.name.text() else {
        return Err(malformed("null or non-UTF-8 field name"));
    };
    if name.len() > TagId::MAX_BYTES {
        return Err(limit("field name exceeds the byte limit"));
    }
    if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
        return Err(malformed("invalid field name"));
    }
    Ok(name)
}

pub(super) fn builtin(field: &StructureField, name: &str, operation: Operation) -> Result<u32> {
    let unsupported = || {
        PlcError::new(
            ErrorKind::Unsupported(operation),
            format!("unsupported OPC UA structure field type or rank for {name}"),
        )
    };
    let (0, Identifier::Numeric(kind @ 1..=12)) =
        (field.data_type.namespace, &field.data_type.identifier)
    else {
        return Err(unsupported());
    };
    match (
        field.value_rank,
        field.array_dimensions.as_deref().unwrap_or_default(),
    ) {
        (-1 | 1, []) | (1, [_]) => Ok(*kind),
        (-1 | 1, _) => Err(malformed("dimensions disagree with field rank")),
        _ => Err(unsupported()),
    }
}

fn array(
    reader: &mut BoundedReader<'_>,
    field: &StructureField,
    kind: u32,
    left: &mut usize,
) -> Result<PlcValue> {
    let Some(count) = length(reader)? else {
        return Ok(PlcValue::Null);
    };
    // Even a null String needs its four-byte prefix. Validate against the
    // body, declared dimension and node budget before reserving any elements.
    let width = match kind {
        1..=3 => 1,
        4 | 5 => 2,
        8 | 9 | 11 => 8,
        _ => 4,
    };
    check_count(
        "structure array",
        count,
        reader.remaining().checked_div(width).unwrap_or(0),
    )?;
    if let Some([maximum]) = field.array_dimensions.as_deref()
        && *maximum != 0
    {
        check_count(
            "structure dimension",
            count,
            usize::try_from(*maximum).unwrap_or(usize::MAX),
        )?;
    }
    *left = left
        .checked_sub(count)
        .ok_or_else(|| limit("array node budget exceeded"))?;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(scalar(reader, kind, field.max_string_length)?);
    }
    Ok(PlcValue::List(values))
}

fn scalar(reader: &mut BoundedReader<'_>, kind: u32, max_string_length: u32) -> Result<PlcValue> {
    Ok(match kind {
        1 => PlcValue::Bool(reader.read_u8()? != 0),
        2 => PlcValue::I8(reader.read_i8()?),
        3 => PlcValue::U8(reader.read_u8()?),
        4 => PlcValue::I16(reader.read_i16(LITTLE)?),
        5 => PlcValue::U16(reader.read_u16(LITTLE)?),
        6 => PlcValue::I32(reader.read_i32(LITTLE)?),
        7 => PlcValue::U32(reader.read_u32(LITTLE)?),
        8 => PlcValue::I64(reader.read_i64(LITTLE)?),
        9 => PlcValue::U64(reader.read_u64(LITTLE)?),
        10 => PlcValue::F32(reader.read_f32(LITTLE)?),
        11 => PlcValue::F64(reader.read_f64(LITTLE)?),
        // builtin() accepts only 1..=12, leaving String.
        _ => {
            let Some(size) = length(reader)? else {
                return Ok(PlcValue::Null);
            };
            let max = match max_string_length {
                0 => MAX_STRING_BYTES,
                n => usize::try_from(n)
                    .unwrap_or(usize::MAX)
                    .min(MAX_STRING_BYTES),
            };
            let bytes = reader.read_bytes(size, max)?;
            let text =
                std::str::from_utf8(bytes).map_err(|_utf8| malformed("invalid UTF-8 String"))?;
            PlcValue::String(text.to_owned())
        }
    })
}

fn length(reader: &mut BoundedReader<'_>) -> Result<Option<usize>> {
    match reader.read_i32(LITTLE)? {
        -1 => Ok(None),
        n => usize::try_from(n)
            .map(Some)
            .map_err(|_negative| malformed("invalid negative length")),
    }
}

fn check_count(field: &'static str, count: usize, max: usize) -> Result<()> {
    if count > max {
        return Err(ParseError::CountLimit { field, count, max }.into());
    }
    Ok(())
}

fn malformed(reason: &str) -> PlcError {
    PlcError::new(
        ErrorKind::MalformedData,
        format!("OPC UA structure: {reason}"),
    )
}

fn limit(reason: &str) -> PlcError {
    PlcError::new(
        ErrorKind::ResourceLimit,
        format!("OPC UA structure: {reason}"),
    )
}

#[cfg(test)]
mod tests;
