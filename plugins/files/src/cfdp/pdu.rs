//! The CFDP PDUs of a class 1 transfer (CCSDS 727.0-B-5): Metadata, File Data and EOF are written and
//! read; the other directives are read as far as their name. Files of 4 GiB and more, the CRC of a
//! PDU and segment metadata, which `CfdpManager` never sends, are refused.

use serde::{Deserialize, Serialize};

/// The condition code of an EOF PDU that cancels the transfer.
pub const CANCELED: u8 = 2;

/// Bytes of each entity id and of the sequence number in the PDUs that are sent: the width of their
/// types in F Prime.
pub const WIDTH: usize = 4;

/// Bytes of a File Data PDU that are not file data, as it is sent: 4 of fixed header, the entity ids and
/// the sequence number, 4 of offset.
pub const FILE_DATA_OVERHEAD: usize = 4 + 3 * WIDTH + 4;

/// The directive codes and their names; `Pdu::Other` holds the name of one that is not read further.
const DIRECTIVES: [(u8, &str); 7] =
    [(4, "Eof"), (5, "Finished"), (6, "Ack"), (7, "Metadata"), (8, "Nak"), (9, "Prompt"), (12, "KeepAlive")];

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

/// The content of a PDU. The file data of `FileData` are the last `length` bytes of the PDU; `Other` is a
/// directive no class 1 transfer uses, by its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Pdu {
    Metadata { size: u64, source: String, destination: String, modular_checksum: bool },
    FileData { offset: u64, length: usize },
    Eof { condition: u8, checksum: u32, size: u64 },
    Other { directive: String },
}

/// A PDU of a class 1 transaction from `header.source_entity`, with entity ids and sequence number of
/// `width` bytes each; `data` is the file data of a `FileData`.
pub fn encode(width: usize, header: &Header, pdu: &Pdu, data: &[u8]) -> Result<Vec<u8>, String> {
    let field = |what: &str, value: u64| match value.to_be_bytes().split_at_checked(8usize.wrapping_sub(width)) {
        Some((before, bytes)) if width > 0 && before.iter().all(|byte| *byte == 0) => Ok(bytes.to_vec()),
        _ => Err(format!("{what} {value} does not fit {width} bytes")),
    };
    let word = |what: &str, value: u64| {
        u32::try_from(value).map(u32::to_be_bytes).map_err(|_| format!("{what} {value} is not a 32-bit number"))
    };
    let source = field("entity id", header.source_entity)?;
    let mut body = Vec::new();
    match pdu {
        Pdu::Metadata { size, source, destination, .. } => {
            // Closure not requested and the modular checksum, then the size and the two names.
            body.extend([7, 0]);
            body.extend(word("file size", *size)?);
            for name in [source, destination] {
                body.push(u8::try_from(name.len()).map_err(|_| format!("\"{name}\" is longer than 255 bytes"))?);
                body.extend(name.as_bytes());
            }
        }
        Pdu::FileData { offset, .. } => body = [&word("offset", *offset)?[..], data].concat(),
        Pdu::Eof { condition, checksum, size } => {
            body.extend([&[4, condition << 4][..], &checksum.to_be_bytes(), &word("file size", *size)?].concat());
            // 727.0-B-5 5.2.2: an EOF that reports a condition names the entity where it arose.
            if *condition != 0 {
                body.extend([6, width as u8]);
                body.extend(&source);
            }
        }
        Pdu::Other { directive } => return Err(format!("a {directive} PDU is not sent")),
    }
    let [high, low] =
        u16::try_from(body.len()).map_err(|_| format!("{} bytes do not fit one PDU", body.len()))?.to_be_bytes();
    // Version 1, towards the receiver, unacknowledged, no CRC, file sizes of 32 bits.
    let kind = if matches!(pdu, Pdu::FileData { .. }) { 0x34 } else { 0x24 };
    let (sequence, destination) =
        (field("sequence number", header.transaction)?, field("entity id", header.destination_entity)?);
    Ok([&[kind, high, low, (width as u8 - 1) * 0x11][..], &source, &sequence, &destination, &body].concat())
}

/// The number in the next `length` bytes (8 at most) of `rest`, which are taken off it.
fn number(rest: &mut &[u8], length: usize) -> Result<u64, String> {
    let (taken, after) = rest.split_at_checked(length).ok_or("CFDP PDU: shorter than its fields")?;
    *rest = after;
    Ok(taken.iter().fold(0, |number, byte| number << 8 | u64::from(*byte)))
}

/// Decode one PDU: `packet` is the PDU and nothing else.
pub fn decode(packet: &[u8]) -> Result<(Header, Pdu), String> {
    let Some((&[flags, high, low, lengths], mut rest)) = packet.split_first_chunk() else {
        return Err(format!("{} bytes are no CFDP PDU", packet.len()));
    };
    let refused = [(flags >> 5 ^ 1, "another version than 1"), (flags & 2, "a CRC"), (flags & 1, "large file sizes")];
    if let Some((_, what)) = refused.iter().chain(&[(lengths & 8, "segment metadata")]).find(|(set, _)| *set != 0) {
        return Err(format!("CFDP PDU with {what}: not supported"));
    }
    let (ids, sequence) = (usize::from(lengths >> 4 & 7) + 1, usize::from(lengths & 7) + 1);
    let rest = &mut rest;
    let header = Header {
        source_entity: number(rest, ids)?,
        transaction: number(rest, sequence)?,
        destination_entity: number(rest, ids)?,
        acknowledged: flags & 4 == 0,
    };
    let declared = usize::from(u16::from_be_bytes([high, low]));
    if rest.len() != declared {
        return Err(format!("CFDP PDU: its length field says {declared} bytes, {} follow its header", rest.len()));
    }
    if flags & 0x10 != 0 {
        return Ok((header, Pdu::FileData { offset: number(rest, 4)?, length: rest.len() }));
    }
    let code = number(rest, 1)? as u8;
    let pdu = match DIRECTIVES.iter().find(|(known, _)| *known == code) {
        Some((7, _)) => {
            let modular_checksum = number(rest, 1)? & 0x0f == 0;
            let size = number(rest, 4)?;
            let mut name = || {
                let length = number(rest, 1)? as usize;
                let (text, after) = rest.split_at_checked(length).ok_or("CFDP PDU: a file name is cut short")?;
                *rest = after;
                Ok::<_, String>(String::from_utf8_lossy(text).into_owned())
            };
            // Options, which may follow, say nothing a class 1 transfer needs.
            Pdu::Metadata { size, source: name()?, destination: name()?, modular_checksum }
        }
        // With a fault, the entity where it arose follows: nothing a class 1 transfer needs either.
        Some((4, _)) => Pdu::Eof {
            condition: (number(rest, 1)? >> 4) as u8,
            checksum: number(rest, 4)? as u32,
            size: number(rest, 4)?,
        },
        Some((_, name)) => Pdu::Other { directive: name.to_string() },
        None => return Err(format!("CFDP PDU: unknown directive code {code}")),
    };
    Ok((header, pdu))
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
            assert_eq!(encode(WIDTH, &HEADER, &pdu, &data).unwrap(), bytes, "{pdu:?}");
            assert_eq!(decode(&bytes).unwrap(), (HEADER, pdu));
        }
        assert_eq!(vectors()[1].2.len(), FILE_DATA_OVERHEAD + 10);
        // An EOF PDU that cancels names the entity that cancels; it reads back.
        let cancel = Pdu::Eof { condition: CANCELED, checksum: 7, size: 5 };
        let bytes = encode(WIDTH, &HEADER, &cancel, &[]).unwrap();
        assert_eq!(bytes[bytes.len() - 6..], [6, 4, 0, 0, 0, 100]);
        assert_eq!(decode(&bytes).unwrap(), (HEADER, cancel));
        // What the fields of a PDU cannot hold is refused.
        let eof = &vectors()[2].0;
        let far = Header { source_entity: 1 << 32, ..HEADER };
        assert!(encode(WIDTH, &far, eof, &[]).unwrap_err().contains("does not fit 4 bytes"));
        for width in [0, 9, usize::MAX] {
            assert!(encode(width, &HEADER, eof, &[]).unwrap_err().contains("does not fit"), "{width}");
        }
        let long = Pdu::Metadata { size: 0, source: "a".repeat(256), destination: "b".into(), modular_checksum: true };
        assert!(encode(WIDTH, &HEADER, &long, &[]).unwrap_err().contains("255"));
        let large = Pdu::Eof { condition: 0, checksum: 0, size: 1 << 32 };
        assert!(encode(WIDTH, &HEADER, &large, &[]).unwrap_err().contains("32-bit"));
        assert!(encode(WIDTH, &HEADER, &vectors()[1].0, &[0; 65532]).unwrap_err().contains("one PDU"));
        assert!(encode(WIDTH, &HEADER, &Pdu::Other { directive: "Nak".into() }, &[]).is_err());
    }

    #[test]
    fn a_directive_of_class_2_is_named_and_not_read_further() {
        // ACK of an EOF, NAK, Finished, Keep Alive, Prompt: the directive code, then whatever follows.
        for (code, name) in [(6, "Ack"), (8, "Nak"), (5, "Finished"), (0x0c, "KeepAlive"), (9, "Prompt")] {
            let pdu = [&[0x20, 0, 3, 0, 42, 7, 100][..], &[code, 0xff, 0xff]].concat();
            let (header, pdu) = decode(&pdu).unwrap();
            assert_eq!((header.source_entity, header.transaction, header.destination_entity), (42, 7, 100));
            assert!(header.acknowledged);
            assert_eq!(pdu, Pdu::Other { directive: name.into() });
        }
        assert!(decode(&[0x20, 0, 1, 0, 42, 7, 100, 0x33]).unwrap_err().contains("unknown directive code 51"));
    }

    /// `pdu`, written with 4-byte fields, with entity ids of `ids` bytes and a sequence number of
    /// `sequence` bytes: the last bytes of the 4-byte fields are kept.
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
    fn entity_ids_and_sequence_numbers_of_any_length_are_written_and_read() {
        for (pdu, data, bytes) in vectors() {
            for ids in 1..=8 {
                for sequence in 1..=8 {
                    let packet = narrowed(&bytes, ids, sequence);
                    assert_eq!(decode(&packet).unwrap(), (HEADER, pdu.clone()), "{ids} and {sequence} bytes");
                    if ids == sequence {
                        assert_eq!(encode(ids, &HEADER, &pdu, &data).unwrap(), packet, "{ids} bytes");
                    }
                }
            }
        }
        // Sequence number 70000 in 3 bytes, as `CfdpManager` writes it, and entity ids in 3 bytes.
        let eof = hex(&["24000a02", "2a", "011170", "64", "04000f120a0c0000000a"].concat());
        assert_eq!(decode(&eof).unwrap().0.transaction, 70000);
        let eof = hex(&["24000a20", "01e240", "07", "01e241", "04000f120a0c0000000a"].concat());
        let (header, _) = decode(&eof).unwrap();
        assert_eq!((header.source_entity, header.transaction, header.destination_entity), (123_456, 7, 123_457));
        // The largest values of each width, and one more, which that width does not hold.
        for width in 1..=8 {
            let most = u64::MAX >> (64 - 8 * width);
            let header = Header { source_entity: most, destination_entity: most - 1, transaction: most, ..HEADER };
            let cancel = Pdu::Eof { condition: CANCELED, checksum: 7, size: 5 };
            let bytes = encode(width, &header, &cancel, &[]).unwrap();
            assert_eq!(bytes.len(), 4 + 3 * width + 10 + 2 + width);
            assert_eq!(decode(&bytes).unwrap(), (header, cancel.clone()), "{width} bytes");
            if let Some(more) = most.checked_add(1) {
                let header = Header { transaction: more, ..HEADER };
                assert!(encode(width, &header, &cancel, &[]).unwrap_err().contains("does not fit"));
            }
        }
    }

    #[test]
    fn what_is_not_supported_or_does_not_hold_its_fields_is_refused_with_the_reason() {
        let pdu = |text: &str| decode(&hex(&text.replace(' ', ""))).unwrap_err();
        // PDUs on which a decoder that trusts the length field reads past the end: File Data with the
        // segment metadata flag and a body of 4 bytes, the same with a length of segment metadata, and
        // an EOF PDU of 9 bytes.
        assert!(pdu("34 0004 08 2a 07 64 00000000").contains("segment metadata"));
        assert!(pdu("34 0005 08 2a 07 64 05 00000000").contains("segment metadata"));
        assert!(pdu("24 0009 00 2a 07 64 04 0000000000000000").contains("shorter than its fields"));
        assert!(pdu("26 000a 00 2a 07 64 04 00 0f120a0c 0000000a").contains("a CRC"));
        assert!(pdu("25 000a 00 2a 07 64 04 00 0f120a0c 0000000a").contains("large file sizes"));
        assert!(pdu("44 000a 00 2a 07 64 04 00 0f120a0c 0000000a").contains("version"));
        // A body shorter than its fixed fields: the offset, the directive code, the fields of Metadata
        // and its names, the size of an EOF.
        for short in [
            "34 0003 00 2a 07 64 000000",
            "24 0000 00 2a 07 64",
            "24 0005 00 2a 07 64 07 00 000000",
            "24 0007 00 2a 07 64 07 00 0000000a 05",
            "24 000b 00 2a 07 64 07 00 0000000a 02 6162 03 62",
            "24 0009 00 2a 07 64 04 20 0f120a0c 00000a",
        ] {
            let said = pdu(short);
            assert!(said.contains("shorter than its fields") || said.contains("cut short"), "{short}: {said}");
        }
        // A length field that is not the number of bytes after the header, and a header cut short.
        assert!(pdu("24 000b 00 2a 07 64 04 00 0f120a0c 0000000a").contains("says 11 bytes, 10 follow"));
        assert!(pdu("24 0009 00 2a 07 64 04 00 0f120a0c 0000000a").contains("says 9 bytes, 10 follow"));
        assert!(pdu("24 000a 77 2a 07 64 04 00 0f120a0c 0000000a").contains("shorter than its fields"));
        assert!(pdu("24 000a").contains("3 bytes are no CFDP PDU"));
        // Options after the names of a Metadata PDU are not read; the PDU is.
        let options = hex("24000e002a076407000000000a0161016201020304");
        assert!(matches!(decode(&options).unwrap().1, Pdu::Metadata { size: 10, .. }));
    }

    /// What `decode` accepts is written again and says the same when read again. Names that are not
    /// UTF-8 are read with replacement characters, and can then be too long to write.
    fn read_and_written_again(packet: &[u8]) -> bool {
        let Ok((header, pdu)) = decode(packet) else { return false };
        let data = match pdu {
            Pdu::FileData { length, .. } => &packet[packet.len() - length..],
            _ => &[],
        };
        if matches!(pdu, Pdu::Other { .. }) {
            return true;
        }
        // What is written is of class 1 and announces the modular checksum.
        let pdu = match pdu {
            Pdu::Metadata { size, source, destination, .. } => {
                Pdu::Metadata { size, source, destination, modular_checksum: true }
            }
            other => other,
        };
        match encode(8, &header, &pdu, data) {
            Ok(bytes) => {
                assert_eq!(decode(&bytes).unwrap(), (Header { acknowledged: false, ..header }, pdu), "{packet:02x?}");
                assert_eq!(bytes[bytes.len() - data.len()..], *data);
            }
            Err(said) => assert!(said.contains("255"), "{said}: {packet:02x?}"),
        }
        true
    }

    #[test]
    fn a_pdu_that_is_cut_changed_or_made_of_random_bytes_is_refused_or_read_without_a_panic() {
        // Every length of entity id and sequence number, since the fields are where the header says.
        let mut valid: Vec<Vec<u8>> = vectors().into_iter().map(|(_, _, bytes)| bytes).collect();
        for bytes in valid.clone() {
            valid.extend([1, 3, 5, 8].map(|width| narrowed(&bytes, width, 9 - width)));
        }
        valid.push(encode(WIDTH, &HEADER, &Pdu::Eof { condition: CANCELED, checksum: 7, size: 5 }, &[]).unwrap());
        valid.push(hex("24000e002a076407000000000a0161016201020304"));
        valid.push(hex("200003002a07640800ff"));
        for bytes in &valid {
            for length in 0..bytes.len() {
                assert!(decode(&bytes[..length]).is_err(), "{length} bytes of {bytes:02x?}");
            }
            assert!(decode(&[&bytes[..], &[0]].concat()).is_err(), "a byte after {bytes:02x?}");
            assert!(read_and_written_again(bytes));
        }
        // The same numbers at every run: xorshift64.
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 16) as usize % below
        };
        let mut read = 0;
        for round in 0..6000 {
            // One to four bytes of a valid PDU changed, and at times the PDU cut or its length field
            // set to what is left.
            let mut changed = valid[round % valid.len()].clone();
            for _ in 0..=random(4) {
                let at = random(changed.len());
                changed[at] = random(256) as u8;
            }
            if random(3) == 0 {
                changed.truncate(random(changed.len() + 1));
            }
            read += usize::from(read_and_written_again(&changed));
            // A header that agrees with itself, of every kind of PDU and width of field, then random bytes.
            let (ids, sequence, length) = (random(8), random(8), random(40));
            let first = [0x24, 0x34, 0x20, 0x30][random(4)];
            let mut packet = vec![first, 0, length as u8, (ids << 4 | sequence) as u8];
            packet.extend((0..2 * ids + sequence + 3 + length).map(|_| random(256) as u8));
            if first & 0x10 == 0 && length > 0 && random(4) != 0 {
                packet[2 * ids + sequence + 7] = DIRECTIVES[random(7)].0;
            }
            read += usize::from(read_and_written_again(&packet));
        }
        // The check is not of refusals alone.
        assert!(read > 2000, "{read} PDUs were read");
    }
}
