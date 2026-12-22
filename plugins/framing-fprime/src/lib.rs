//! The F Prime framing layer `fprime` and the profile of the same name:
//! start word, packet length, packet, CRC-32 of everything before it.
//! All fields are 32-bit big-endian. The start word is `0xDEADBEEF` unless the option `start-word` gives the one
//! of a project that frames this way under another word.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use groundkit_core::Dictionary;
use groundkit_core::{
    Deframe, Deframed, Error, Frame, FramingLayer, Manifest, OptionSpec, PacketMeta, PeerInfo, Plugin, PluginConfig,
    Registry, Result,
};
use std::sync::Arc;

/// The start word of F Prime.
const START: u32 = 0xDEAD_BEEF;
const HEADER: usize = 8;
const TRAILER: usize = 4;
/// A length at or above this is not a frame.
const MAX_PACKET: usize = 4096;

pub struct FprimeFramingPlugin;

impl Plugin for FprimeFramingPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "framing-fprime",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![
                OptionSpec {
                    name: START_WORD,
                    help: "Start word of a frame, four bytes, decimal or 0x hexadecimal: the one of flight software that frames as F Prime does under another word [default: 0xDEADBEEF]",
                    default: None,
                    secret: false,
                },
                OptionSpec {
                name: FLIGHT_FRAME_SIZE,
                help: "Largest frame in bytes, header and checksum included, the flight software accepts: a larger one is not sent. Flight software built with a smaller accumulator than given here still drops the frames [default: ComFprimeConfig.BuffMgr.frameAccumulatorSize of the dictionary, else 2048]",
                default: None,
                secret: false,
            },
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        // Also when another framing is in use: an option that is wrong is refused, not ignored.
        reg.add_option_check(Arc::new(|cfg, startup| FprimeFraming::new(cfg, startup.dictionary).map(|_| ())));
        reg.add_framing_layer("fprime", Arc::new(|cfg, dict| Ok(Arc::new(FprimeFraming::new(cfg, dict)?))))?;
        reg.add_framing_profile("fprime", &["fprime"])
    }
}

const START_WORD: &str = "start-word";
const FLIGHT_FRAME_SIZE: &str = "flight-frame-size";
/// `frameAccumulatorSize` of the stock `ComFprime` subtopology: a frame that does not fit there is dropped.
const STOCK_FLIGHT_FRAME: usize = 2048;
/// That constant, when a project puts it in its dictionary.
const FLIGHT_CONSTANT: &str = "ComFprimeConfig.BuffMgr.frameAccumulatorSize";

/// `start`: the start word, sent and expected. `flight_frame`: the largest frame sent. Receiving has the
/// limit of the framing alone.
pub struct FprimeFraming {
    start: [u8; 4],
    flight_frame: usize,
}

/// The option `start-word`: a number of 32 bits, decimal or `0x` hexadecimal.
fn start_word(cfg: &PluginConfig) -> Result<[u8; 4]> {
    let Some(text) = cfg.get(START_WORD) else { return Ok(START.to_be_bytes()) };
    let parsed = match text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        // `from_str_radix` takes a sign, which a start word has not.
        Some(hex) if !hex.starts_with('+') => u32::from_str_radix(hex, 16).ok(),
        Some(_) => None,
        None => text.parse::<u32>().ok().filter(|_| !text.starts_with('+')),
    };
    let word = parsed.ok_or_else(|| {
        let message =
            format!("{START_WORD}: \"{text}\" is not a number from 0 to 0xFFFFFFFF, decimal or 0x hexadecimal");
        Error::Config(message)
    })?;
    Ok(word.to_be_bytes())
}

impl FprimeFraming {
    /// The largest frame the flight software accepts is the option, else what the dictionary has, else
    /// what stock F Prime has. The option goes from a frame of one byte to the largest of this framing.
    pub fn new(cfg: &PluginConfig, dict: &Dictionary) -> Result<FprimeFraming> {
        let (least, most) = (HEADER + TRAILER + 1, HEADER + TRAILER + MAX_PACKET - 1);
        let flight_frame = match cfg.parse_optional::<usize>(FLIGHT_FRAME_SIZE)? {
            Some(size) if (least..=most).contains(&size) => size,
            Some(size) => {
                let message = format!("{FLIGHT_FRAME_SIZE}: {size} is not a number of bytes from {least} to {most}");
                return Err(Error::Config(message));
            }
            None => {
                let constants = dict.json["constants"].as_array();
                let constant = constants.and_then(|all| all.iter().find(|c| c["qualifiedName"] == FLIGHT_CONSTANT));
                let size = constant.and_then(|c| c["value"].as_u64()).and_then(|size| usize::try_from(size).ok());
                size.map_or(STOCK_FLIGHT_FRAME, |size| size.max(least))
            }
        };
        Ok(FprimeFraming { start: start_word(cfg)?, flight_frame })
    }
}

impl FramingLayer for FprimeFraming {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        Box::new(FprimeFraming { start: self.start, flight_frame: self.flight_frame })
    }
    fn framer(&self) -> Box<dyn Frame> {
        Box::new(FprimeFraming { start: self.start, flight_frame: self.flight_frame })
    }
    fn limit(&self) -> Option<String> {
        let frame = self.flight_frame;
        (frame < HEADER + TRAILER + MAX_PACKET - 1).then(|| {
            format!("frames of at most {frame} bytes, frameAccumulatorSize of ComFprime: --framing-fprime-{FLIGHT_FRAME_SIZE}")
        })
    }
}

impl Frame for FprimeFraming {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        // The receiver takes a length of 4,096 or more for noise.
        if packet.len() >= MAX_PACKET {
            let message =
                format!("packet of {} bytes exceeds the {} of an F Prime frame", packet.len(), MAX_PACKET - 1);
            return Err(Error::Invalid(message));
        }
        let frame = HEADER + packet.len() + TRAILER;
        if frame > self.flight_frame {
            return Err(Error::Invalid(format!(
                "frame of {frame} bytes exceeds the {} the flight software accepts (frameAccumulatorSize of ComFprime, --framing-fprime-{FLIGHT_FRAME_SIZE})",
                self.flight_frame
            )));
        }
        let start = out.len();
        out.put_slice(&self.start);
        out.put_u32(packet.len() as u32);
        out.put_slice(packet);
        let checksum = groundkit_core::crc32(&out[start..]);
        out.put_u32(checksum);
        Ok(())
    }
}

/// Where the next frame may begin: the first position whose bytes are, as far as the
/// input goes, a prefix of the start word.
fn find_start(input: &[u8], start: [u8; 4]) -> usize {
    (0..input.len()).find(|&i| input[i..].iter().zip(start).all(|(a, b)| *a == b)).unwrap_or(input.len())
}

impl Deframe for FprimeFraming {
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()> {
        // Bytes that belong to no frame, reported as one piece.
        let mut junk = BytesMut::new();
        let flush = |junk: &mut BytesMut, out: &mut Vec<Deframed>, reason: &str| {
            if !junk.is_empty() {
                out.push(Deframed::Discarded { bytes: junk.split().freeze(), reason: reason.into() });
            }
        };
        loop {
            let skip = find_start(input, self.start);
            junk.extend_from_slice(&input.split_to(skip));
            if input.len() < HEADER {
                break;
            }
            let length = u32::from_be_bytes([input[4], input[5], input[6], input[7]]) as usize;
            let total = HEADER + length + TRAILER;
            if length >= MAX_PACKET {
                // Not a frame: step over this start word and search again.
                junk.extend_from_slice(&input.split_to(1));
                continue;
            }
            if input.len() < total {
                break;
            }
            let expected = groundkit_core::crc32(&input[..HEADER + length]).to_be_bytes();
            if input[HEADER + length..total] != expected {
                flush(&mut junk, out, "no start word");
                junk.extend_from_slice(&input.split_to(1));
                flush(&mut junk, out, "checksum mismatch");
                continue;
            }
            flush(&mut junk, out, "no start word");
            input.advance(HEADER);
            let bytes: Bytes = input.split_to(length).freeze();
            input.advance(TRAILER);
            out.push(Deframed::Packet { bytes, meta: PacketMeta::default() });
        }
        flush(&mut junk, out, "no start word");
        Ok(())
    }
}
