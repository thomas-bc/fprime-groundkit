//! The CFDP PDUs of a class 1 transfer (CCSDS 727.0-B-5), encoded and decoded with `spacepackets`.
//!
//! Nothing else of the plugin names `spacepackets`: the handlers work on `Header` and `Pdu`.

use serde::{Deserialize, Serialize};
use spacepackets::cfdp::lv::Lv;
use spacepackets::cfdp::pdu::eof::EofPdu;
use spacepackets::cfdp::pdu::file_data::FileDataPdu;
use spacepackets::cfdp::pdu::metadata::{MetadataGenericParams, MetadataPduCreator, MetadataPduReader};
use spacepackets::cfdp::pdu::{CommonPduConfig, FileDirectiveType, PduError, PduHeader, WritablePduPacket};
use spacepackets::cfdp::tlv::EntityIdTlv;
use spacepackets::cfdp::{ChecksumType, ConditionCode, CrcFlag, Direction, LargeFileFlag, PduType, TransmissionMode};
use spacepackets::util::UnsignedByteFieldU32;

/// The condition code of an EOF PDU that cancels the transfer.
pub const CANCELED: u8 = ConditionCode::CancelRequestReceived as u8;

/// Bytes of a File Data PDU that are not file data, as `encode` writes it: 4 of fixed header, 4 for each
/// entity id and for the sequence number, 4 of offset.
pub const FILE_DATA_OVERHEAD: usize = 20;

/// What the header of a PDU says of its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The entity that sends the file.
    pub source_entity: u64,
    pub destination_entity: u64,
    /// The transaction sequence number, chosen by the source entity.
    pub transaction: u64,
    /// Class 2 (acknowledged); class 1 otherwise.
    pub acknowledged: bool,
}

/// The content of a PDU. The file data of `FileData` are the last `length` bytes of the PDU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Pdu {
    Metadata {
        size: u64,
        source: String,
        destination: String,
        modular_checksum: bool,
    },
    FileData {
        offset: u64,
        length: usize,
    },
    Eof {
        condition: u8,
        checksum: u32,
        size: u64,
    },
    /// A directive no class 1 transfer uses: its name.
    Other {
        directive: String,
    },
}

fn written(pdu: &impl WritablePduPacket) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0; pdu.len_written()];
    pdu.write_to_slice(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// A PDU of a class 1 transaction from `header.source_entity`; `data` is the file data of a `FileData`.
/// Entity ids and sequence number take 4 bytes each, the width of their types in F Prime.
pub fn encode(header: &Header, pdu: &Pdu, data: &[u8]) -> Result<Vec<u8>, String> {
    let field = |what: &str, value: u64| {
        u32::try_from(value)
            .map(UnsignedByteFieldU32::new)
            .map_err(|_| format!("{what} {value} is not a 32-bit number"))
    };
    let source = field("entity id", header.source_entity)?;
    let conf = CommonPduConfig::new(
        source,
        field("entity id", header.destination_entity)?,
        field("transaction sequence number", header.transaction)?,
        TransmissionMode::Unacknowledged,
        LargeFileFlag::Normal,
        CrcFlag::NoCrc,
        Direction::TowardsReceiver,
    )
    .map_err(|e| e.to_string())?;
    let directive = PduHeader::from_pdu_conf_for_file_directive(conf);
    match pdu {
        Pdu::Metadata { size, source, destination, .. } => {
            let name = |text| Lv::new_from_str(text).map_err(|_| format!("\"{text}\" is longer than 255 bytes"));
            let params = MetadataGenericParams::new(false, ChecksumType::Modular, *size);
            written(&MetadataPduCreator::new_no_opts(directive, params, name(source)?, name(destination)?))
        }
        Pdu::FileData { offset, .. } => {
            written(&FileDataPdu::new_no_seg_metadata(PduHeader::new_for_file_data_default(conf, 0), *offset, data))
        }
        Pdu::Eof { condition, checksum, size } => {
            let condition = ConditionCode::try_from(*condition).map_err(|_| format!("condition code {condition}"))?;
            // 727.0-B-5 5.2.2: an EOF that reports a condition names the entity where it arose.
            let location = (condition != ConditionCode::NoError).then(|| EntityIdTlv::new(source.into()));
            written(&EofPdu::new(directive, condition, *checksum, *size, location))
        }
        Pdu::Other { directive } => Err(format!("a {directive} PDU is not sent")),
    }
}

/// `CfdpManager` writes entity ids and sequence numbers in the fewest bytes that hold the value (3 for
/// 65536 to 16777215), which the standard allows and `spacepackets` refuses: such a PDU with these fields
/// written in 4 or 8 bytes. `None`: nothing to change, or too short to hold its header.
fn widened(packet: &[u8]) -> Option<Vec<u8>> {
    let lengths = *packet.get(3)?;
    let (ids, sequence) = (usize::from(lengths >> 4 & 7) + 1, usize::from(lengths & 7) + 1);
    let wide = |length: usize| length.next_power_of_two();
    if (wide(ids), wide(sequence)) == (ids, sequence) || packet.len() < 4 + 2 * ids + sequence {
        return None;
    }
    let mut out = packet[..3].to_vec();
    out.push(lengths & 0x88 | ((wide(ids) - 1) as u8) << 4 | (wide(sequence) - 1) as u8);
    let mut at = 4;
    for (length, to) in [(ids, wide(ids)), (sequence, wide(sequence)), (ids, wide(ids))] {
        out.resize(out.len() + to - length, 0);
        out.extend_from_slice(&packet[at..at + length]);
        at += length;
    }
    out.extend_from_slice(&packet[at..]);
    Some(out)
}

/// Decode one PDU: `packet` is the PDU and nothing else.
///
/// `spacepackets` 0.19 panics on some PDUs whose length field, large-file flag, CRC flag or fault location
/// disagree with their bytes (fixed in 0.20), so those are refused here first: the length must be that of
/// the packet, and the flags are those `CfdpManager` never sets and refuses itself. With 0.20 the length
/// check alone is needed, to refuse bytes after the PDU.
pub fn decode(packet: &[u8]) -> Result<(Header, Pdu), String> {
    let &[flags, high, low, ..] = packet else {
        return Err(format!("{} bytes are no CFDP PDU", packet.len()));
    };
    for (bit, what) in [(0x01, "large file sizes"), (0x02, "a CRC")] {
        if flags & bit != 0 {
            return Err(format!("CFDP PDU with {what}: not supported"));
        }
    }
    let wide = widened(packet);
    // The length field counts what follows the header: widening adds to the header only.
    let packet = wide.as_deref().unwrap_or(packet);
    let failed = |e: PduError| format!("CFDP PDU: {e}");
    let (header, body) = PduHeader::from_bytes(packet).map_err(failed)?;
    let declared = usize::from(u16::from_be_bytes([high, low]));
    if body + declared != packet.len() {
        return Err(format!(
            "CFDP PDU: its length field says {declared} bytes, {} follow its header",
            packet.len() - body
        ));
    }
    let conf = header.common_pdu_conf();
    let about = Header {
        source_entity: conf.source_id().value_raw(),
        destination_entity: conf.dest_id().value_raw(),
        transaction: conf.transaction_seq_num.value_raw(),
        acknowledged: conf.trans_mode == TransmissionMode::Acknowledged,
    };
    let text = |lv: Lv<'_>| String::from_utf8_lossy(lv.value()).into_owned();
    let pdu = if header.pdu_type() == PduType::FileData {
        let pdu = FileDataPdu::from_bytes(packet).map_err(failed)?;
        Pdu::FileData { offset: pdu.offset(), length: pdu.file_data().len() }
    } else {
        let code = *packet.get(body).ok_or("CFDP PDU: no directive code")?;
        match FileDirectiveType::try_from(code) {
            Ok(FileDirectiveType::Metadata) => {
                let pdu = MetadataPduReader::from_bytes(packet).map_err(failed)?;
                let params = pdu.metadata_params();
                Pdu::Metadata {
                    size: params.file_size,
                    source: text(pdu.src_file_name()),
                    destination: text(pdu.dest_file_name()),
                    modular_checksum: params.checksum_type == ChecksumType::Modular,
                }
            }
            Ok(FileDirectiveType::Eof) => {
                // Condition code, checksum and size, then with a fault the entity where it arose: a
                // type, a length and that many bytes.
                let location = packet.get(body + 10..).unwrap_or_default();
                if !location.is_empty()
                    && location.get(1).map(|length| 2 + usize::from(*length)) != Some(location.len())
                {
                    return Err("CFDP PDU: the fault location of the EOF PDU is cut short".into());
                }
                let pdu = EofPdu::from_bytes(packet).map_err(failed)?;
                Pdu::Eof { condition: pdu.condition_code() as u8, checksum: pdu.file_checksum(), size: pdu.file_size() }
            }
            Ok(other) => Pdu::Other { directive: format!("{other:?}") },
            Err(_) => return Err(format!("CFDP PDU: unknown directive code {code}")),
        }
    };
    Ok((about, pdu))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
    }

    /// A transfer of ten bytes from entity 100 to entity 42: what the PDUs say, and their bytes.
    fn vectors() -> Vec<(Pdu, Vec<u8>, Vec<u8>)> {
        let data: Vec<u8> = (1..=10).collect();
        let metadata = Pdu::Metadata {
            size: 10,
            source: "a.bin".into(),
            destination: "/flight/a.bin".into(),
            modular_checksum: true,
        };
        vec![
            (
                metadata,
                Vec::new(),
                hex("24001a3300000064000000010000002a07000000000a05612e62696e0d2f666c696768742f612e62696e"),
            ),
            (
                Pdu::FileData { offset: 0, length: 10 },
                data,
                hex("34000e3300000064000000010000002a000000000102030405060708090a"),
            ),
            (
                Pdu::Eof { condition: 0, checksum: 0x0f12_0a0c, size: 10 },
                Vec::new(),
                hex("24000a3300000064000000010000002a04000f120a0c0000000a"),
            ),
        ]
    }

    const HEADER: Header = Header { source_entity: 100, destination_entity: 42, transaction: 1, acknowledged: false };

    #[test]
    fn the_pdus_of_a_class_1_transfer_are_written_and_read_back() {
        for (pdu, data, bytes) in vectors() {
            assert_eq!(encode(&HEADER, &pdu, &data).unwrap(), bytes, "{pdu:?}");
            assert_eq!(decode(&bytes).unwrap(), (HEADER, pdu));
        }
        assert_eq!(vectors()[1].2.len(), FILE_DATA_OVERHEAD + 10);
        // An EOF PDU that cancels names the entity that cancels; it reads back.
        let cancel = Pdu::Eof { condition: CANCELED, checksum: 7, size: 5 };
        let bytes = encode(&HEADER, &cancel, &[]).unwrap();
        assert_eq!(bytes[bytes.len() - 6..], [6, 4, 0, 0, 0, 100]);
        assert_eq!(decode(&bytes).unwrap(), (HEADER, cancel));
        // What the fields of a PDU cannot hold is refused.
        let far = Header { source_entity: 1 << 32, ..HEADER };
        assert!(encode(&far, &vectors()[2].0, &[]).unwrap_err().contains("32-bit"));
        let long = Pdu::Metadata { size: 0, source: "a".repeat(256), destination: "b".into(), modular_checksum: true };
        assert!(encode(&HEADER, &long, &[]).unwrap_err().contains("255"));
    }

    #[test]
    fn a_directive_of_class_2_is_named_and_not_read_further() {
        // ACK of an EOF, NAK, Finished, Keep Alive, Prompt: the directive code, then whatever follows.
        for (code, name) in [(6, "Ack"), (8, "Nak"), (5, "Finished"), (0x0c, "KeepAlive"), (9, "Prompt")] {
            let pdu = [&[0x20, 0, 3, 0, 42, 7, 100][..], &[code, 0xff, 0xff]].concat();
            let (header, pdu) = decode(&pdu).unwrap();
            assert_eq!((header.source_entity, header.transaction, header.destination_entity), (42, 7, 100));
            assert_eq!(pdu, Pdu::Other { directive: name.into() });
        }
        assert!(decode(&[0x20, 0, 1, 0, 42, 7, 100, 0x33]).unwrap_err().contains("unknown directive code 51"));
    }

    /// `pdu` with entity ids of `ids` bytes and a sequence number of `sequence` bytes: the last bytes of
    /// the 4-byte fields are kept.
    fn narrowed(pdu: &[u8], ids: usize, sequence: usize) -> Vec<u8> {
        let mut out = pdu[..3].to_vec();
        out.push(((ids - 1) << 4 | (sequence - 1)) as u8);
        for (at, length) in [(4, ids), (8, sequence), (12, ids)] {
            let field = [&[0; 4][..], &pdu[at..at + 4]].concat();
            out.extend(&field[8 - length..]);
        }
        out.extend(&pdu[16..]);
        out
    }

    #[test]
    fn entity_ids_and_sequence_numbers_of_any_length_are_read() {
        for (pdu, _, bytes) in vectors() {
            for ids in 1..=8 {
                for sequence in 1..=8 {
                    let packet = narrowed(&bytes, ids, sequence);
                    assert_eq!(decode(&packet).unwrap(), (HEADER, pdu.clone()), "{ids} and {sequence} bytes");
                }
            }
        }
        // Sequence number 70000 in 3 bytes, as `CfdpManager` writes it, and entity ids in 3 bytes.
        let eof = hex(&["24000a02", "2a", "011170", "64", "04000f120a0c0000000a"].concat());
        assert_eq!(decode(&eof).unwrap().0.transaction, 70000);
        let eof = hex(&["24000a20", "01e240", "07", "01e241", "04000f120a0c0000000a"].concat());
        let (header, _) = decode(&eof).unwrap();
        assert_eq!((header.source_entity, header.transaction, header.destination_entity), (123_456, 7, 123_457));
        // Nothing is widened that needs no widening or is cut short.
        assert_eq!(widened(&vectors()[0].2), None);
        assert_eq!(widened(&eof[..9]), None);
        assert_eq!(widened(&eof).unwrap().len(), eof.len() + 2);
    }

    #[test]
    fn a_pdu_that_is_cut_or_changed_is_refused_or_read_without_a_panic() {
        // Every length of entity id and sequence number, since the checks depend on where fields are.
        let mut valid: Vec<Vec<u8>> = vectors().into_iter().map(|(_, _, bytes)| bytes).collect();
        for bytes in valid.clone() {
            valid.extend([
                narrowed(&bytes, 1, 1),
                narrowed(&bytes, 3, 3),
                narrowed(&bytes, 2, 5),
                narrowed(&bytes, 8, 8),
            ]);
        }
        let cancel = encode(&HEADER, &Pdu::Eof { condition: CANCELED, checksum: 7, size: 5 }, &[]).unwrap();
        valid.push(cancel);
        for bytes in &valid {
            for length in 0..bytes.len() {
                assert!(decode(&bytes[..length]).is_err(), "{length} bytes of {bytes:02x?}");
            }
            assert!(decode(&[&bytes[..], &[0]].concat()).is_err(), "a byte after {bytes:02x?}");
            for at in 0..bytes.len() {
                for value in 0..=255 {
                    let mut changed = bytes.clone();
                    changed[at] = value;
                    // File data that is read is inside the packet.
                    if let Ok((_, Pdu::FileData { length, .. })) = decode(&changed) {
                        assert!(length <= changed.len());
                    }
                }
            }
        }
    }
}
