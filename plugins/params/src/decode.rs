//! Reading a `.dat` file.

use crate::{checksum, Param, ParamDictionary, DELIMITER};
use groundkit_core::dictionary::Reader;
use groundkit_core::serde_json::Value;
use std::collections::HashMap;

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, b| (acc << 8) | u64::from(*b))
}

/// The values of the file; `changed` takes the parameters whose value does not encode to the bytes read.
pub(crate) fn from_dat<'a>(
    dict: &'a ParamDictionary,
    dat: &[u8],
    changed: &mut Vec<&'a Param>,
) -> Result<Vec<(&'a Param, Value)>, String> {
    if dat.len() < 4 {
        return Err(format!("File too small to contain CRC header: expected at least 4 bytes, got {}", dat.len()));
    }
    let (file_crc, data) = (be(&dat[..4]) as u32, &dat[4..]);
    let computed = checksum(data);
    if file_crc != computed {
        return Err(format!("CRC mismatch: file header has 0x{file_crc:08x}, computed 0x{computed:08x}"));
    }
    // Among parameters with the same identifier, the last.
    let by_id: HashMap<u64, &Param> = dict.params.iter().inspect(|_| crate::read()).map(|p| (p.id, p)).collect();
    let mut params = Vec::new();
    // Offsets in messages count from the start of the file.
    let mut offset = 0;
    while offset < data.len() {
        if data[offset] != DELIMITER {
            let (at, found) = (offset + 4, data[offset]);
            return Err(format!("Invalid delimiter at offset {at}: expected 0xA5, got {found:#x}"));
        }
        offset += 1;
        let field = |offset: usize, size: usize, what: &str| {
            data.get(offset..offset + size).map(be).ok_or_else(|| {
                let (at, left) = (offset + 4, data.len() - offset);
                format!("Incomplete {what} at offset {at}: expected {size} bytes, got {left}")
            })
        };
        let record_size = field(offset, 4, "record size")? as usize;
        offset += 4;
        // The identifier has the size of `FwPrmIdType`.
        let id_size = dict.id_size;
        let id = field(offset, id_size, "parameter ID")?;
        offset += id_size;
        let Some(param) = by_id.get(&id).copied() else {
            return Err(format!("Unknown parameter ID {id} (0x{id:x}) at offset {}", offset - id_size));
        };
        let name = param.full_name();
        let Some(value_size) = record_size.checked_sub(id_size) else {
            return Err(format!(
                "Record of {name} at offset {}: size {record_size} is less than the identifier",
                offset - id_size
            ));
        };
        let left = data.len() - offset;
        if value_size > left {
            let at = offset + 4;
            return Err(format!(
                "Incomplete parameter value for {name} at offset {at}: expected {value_size} bytes, got {left}"
            ));
        }
        let bytes = &data[offset..offset + value_size];
        let mut reader = Reader::new(bytes);
        let decoded = dict.types.decode(&param.ty, &mut reader).map_err(|e| {
            format!("Failed to deserialize parameter {name} (id={id}, type={}): {}", param.ty.name(), e.0)
        })?;
        let decoded = groundkit_core::dictionary::exact(&param.ty, decoded);
        let mut again = Vec::new();
        if dict.types.encode(&param.ty, &decoded, &mut again).is_err() || again != bytes {
            changed.push(param);
        }
        params.push((param, decoded));
        offset += value_size;
    }
    Ok(params)
}
