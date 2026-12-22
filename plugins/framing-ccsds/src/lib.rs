//! CCSDS framing, as the Python GDS does it for the `ComCcsds` subtopology of F Prime:
//!
//! - layer `ccsds-tm-tc`: fixed-size TM frames down (packets may span frames), TC frames up;
//! - layer `ccsds-space-packet`: Space Packets, both directions, inside whole data
//!   units of an outer layer;
//! - layer `ccsds-space-packet-stream`: the same on a byte stream.
//!
//! Profiles: `ccsds` (`space-packet-space-data-link` of the Python GDS, its default)
//! and `ccsds-space-packet` (`raw-space-packet`).
//!
//! Packet metadata: `ccsds.scid` and `ccsds.vcid` from the TM frame, `ccsds.apid` and
//! `ccsds.seq_count` from the Space Packet.
//!
//! The spacecraft identifier, the TM frame size and the application identifiers come
//! from the dictionary (`ComCfg.SpacecraftId`, `ComCfg.TmFrameFixedSize`, `ComCfg.Apid`);
//! the options `scid` and `frame-size` take precedence.

pub mod stage;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use groundkit_core::{
    Deframe, Deframed, Error, Frame, FramingLayer, Manifest, MetaValue, OptionSpec, PacketMeta, PeerInfo, Plugin,
    PluginConfig, Registry, Result,
};
use groundkit_dictionary::{Dictionary, Type};
use stage::{Apids, SpaceDataLink, SpacePacket, SpacePacketSplitter, Stage};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

pub const META_SCID: &str = "ccsds.scid";
pub const META_VCID: &str = "ccsds.vcid";
pub const META_APID: &str = "ccsds.apid";
pub const META_SEQ_COUNT: &str = "ccsds.seq_count";

pub struct CcsdsFramingPlugin;

impl Plugin for CcsdsFramingPlugin {
    fn manifest(&self) -> Manifest {
        let option = |name, help, default| OptionSpec { name, help, default, secret: false };
        Manifest {
            name: "framing-ccsds",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![
                option(
                    "scid",
                    "Spacecraft identifier, 1 to 1023 [default: ComCfg.SpacecraftId of the dictionary, else 0x44]",
                    None,
                ),
                option("vcid", "Virtual channel identifier, 0 to 7", Some("1")),
                option(
                    "frame-size",
                    "Size of TM frames in bytes, 9 to 65535 [default: ComCfg.TmFrameFixedSize of the dictionary, else 1024]",
                    None,
                ),
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        // Also when another framing is in use: an option that is wrong is refused, not ignored. The constants
        // of the dictionary are checked when the layer is built: another framing does not read them.
        reg.add_option_check(Arc::new(|cfg, _| Options::new(cfg).map(|_| ())));
        reg.add_framing_layer("ccsds-tm-tc", Arc::new(|cfg, dict| Ok(Arc::new(SpaceDataLinkLayer::new(cfg, dict)?))))?;
        // One count for the framers and deframers of the run, as the Python GDS.
        for (name, stream) in [("ccsds-space-packet", false), ("ccsds-space-packet-stream", true)] {
            let layer = move |_: &PluginConfig, dict: &Dictionary| -> Result<Arc<dyn FramingLayer>> {
                Ok(Arc::new(SpacePacketLayer {
                    stream,
                    apids: apids(dict),
                    counts: Default::default(),
                    sent: Default::default(),
                }))
            };
            reg.add_framing_layer(name, Arc::new(layer))?;
        }
        // Outermost first.
        reg.add_framing_profile("ccsds", &["ccsds-tm-tc", "ccsds-space-packet"])?;
        reg.add_framing_profile("ccsds-space-packet", &["ccsds-space-packet-stream"])
    }
}

/// An unsigned integer constant of the dictionary.
fn constant(dict: &Dictionary, name: &str) -> Option<u64> {
    let constants = dict.json["constants"].as_array()?;
    constants.iter().find(|c| c["qualifiedName"] == name)?["value"].as_u64()
}

/// The largest TM frame taken (LNK-9): the deframer holds the bytes of one frame while it waits for its end.
const MAX_FRAME: u64 = 65_535;
/// Ten bits in the TM frame (CCSDS 132.0-B) and in the TC frame (CCSDS 232.0-B).
const MAX_SCID: u64 = 0x3FF;
/// Three bits in the TM frame, six in the TC frame: one value serves both directions.
const MAX_VCID: u64 = 7;
const SCID_RANGE: &str =
    "a TM frame (CCSDS 132.0-B) and a TC frame (CCSDS 232.0-B) carry a spacecraft identifier from 0 to 1023";
const VCID_RANGE: &str = "the virtual channel is the same in both directions: a TM frame carries 0 to 7 (CCSDS 132.0-B), a TC frame 0 to 63 (CCSDS 232.0-B)";

/// A numeric option, decimal or `0x` hexadecimal, from `min` to `max`. `why` says where the range comes from.
fn option(cfg: &PluginConfig, name: &str, min: u64, max: u64, why: &str) -> Result<Option<u64>> {
    let Some(text) = cfg.get(name) else { return Ok(None) };
    let parsed = match text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    match parsed {
        Ok(value) if (min..=max).contains(&value) => Ok(Some(value)),
        _ => Err(Error::Config(format!("{name}: \"{text}\" is not a number from {min} to {max}: {why}"))),
    }
}

/// A constant of the dictionary, refused above `max`: no frame has it. `option` is the one that replaces it.
fn bounded(dict: &Dictionary, name: &str, max: u64, why: &str, option: &str) -> Result<Option<u64>> {
    match constant(dict, name) {
        Some(value) if value > max => Err(Error::Config(format!(
            "{name} of the dictionary is {value}: {why}; --framing-ccsds-{option} sets another"
        ))),
        value => Ok(value),
    }
}

/// TM frames down, TC frames up (`SpaceDataLinkFramerDeframer` of the Python GDS).
pub struct SpaceDataLinkLayer {
    scid: u16,
    vcid: u8,
    frame_size: usize,
}

/// The options `scid`, `vcid` and `frame-size`, each within what a frame can have.
struct Options {
    scid: Option<u64>,
    vcid: u8,
    frame_size: Option<u64>,
}

const SMALLEST_FRAME: u64 = (stage::TM_HEADER + stage::TM_TRAILER + 1) as u64;

impl Options {
    fn new(cfg: &PluginConfig) -> Result<Options> {
        let frame = "the size of a TM frame in bytes";
        Ok(Options {
            scid: option(cfg, "scid", 1, MAX_SCID, SCID_RANGE)?,
            vcid: option(cfg, "vcid", 0, MAX_VCID, VCID_RANGE)?.map_or(stage::DEFAULT_VCID, |vcid| vcid as u8),
            frame_size: option(cfg, "frame-size", SMALLEST_FRAME, MAX_FRAME, frame)?,
        })
    }
}

impl SpaceDataLinkLayer {
    /// Each value is the option, else what the dictionary has, else the fallback of the Python GDS.
    pub fn new(cfg: &PluginConfig, dict: &Dictionary) -> Result<SpaceDataLinkLayer> {
        let options = Options::new(cfg)?;
        let frame_range = format!("a TM frame is from {SMALLEST_FRAME} to {MAX_FRAME} bytes");
        let scid = match options.scid {
            None => bounded(dict, "ComCfg.SpacecraftId", MAX_SCID, SCID_RANGE, "scid")?.filter(|scid| *scid != 0),
            scid => scid,
        };
        let frame_size = match options.frame_size {
            None => bounded(dict, "ComCfg.TmFrameFixedSize", MAX_FRAME, &frame_range, "frame-size")?
                .filter(|size| *size >= SMALLEST_FRAME),
            size => size,
        };
        Ok(SpaceDataLinkLayer {
            scid: scid.map_or(stage::FALLBACK_SCID, |scid| scid as u16),
            vcid: options.vcid,
            frame_size: frame_size.map_or(stage::FALLBACK_FRAME_SIZE, |size| size as usize),
        })
    }

    fn stage(&self) -> Box<SpaceDataLink> {
        Box::new(SpaceDataLink::new(self.scid, self.vcid, self.frame_size))
    }
}

impl FramingLayer for SpaceDataLinkLayer {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        self.stage()
    }
    fn framer(&self) -> Box<dyn Frame> {
        self.stage()
    }
}

/// A count that does not follow the one before; `counts` is how many values the count has.
fn gap(of: String, received: u32, expected: u32, counts: u32) -> Deframed {
    let ahead = (received + counts - expected) % counts;
    let meaning = match ahead < counts / 2 {
        true => format!("{ahead} missing"),
        false => "repeated or out of order".to_string(),
    };
    Deframed::Gap { reason: format!("{of}: count {received} received, {expected} expected ({meaning})") }
}

fn warn(warnings: Vec<String>) {
    for warning in warnings {
        tracing::warn!("{}", warning.trim_start_matches("[WARNING] "));
    }
}

impl Frame for SpaceDataLink {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        out.put_slice(&Stage::frame(self, packet).map_err(Error::Invalid)?);
        Ok(())
    }
}

impl Deframe for SpaceDataLink {
    /// One packet per TM frame that completes Space Packets: those packets, in order.
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()> {
        loop {
            let mut warnings = Vec::new();
            let step = Stage::deframe(self, input, &mut warnings);
            warn(warnings);
            input.advance(step.consumed);
            if !step.discarded.is_empty() {
                let reason = match self.checksum_failed {
                    true => "checksum mismatch",
                    false => "no TM frame of this spacecraft and virtual channel",
                };
                out.push(Deframed::Discarded { bytes: step.discarded.into(), reason: reason.to_string() });
            }
            for (received, expected) in self.jumps.drain(..) {
                let frames = format!("TM frames of virtual channel {}", self.vcid);
                out.push(gap(frames, received.into(), expected.into(), 1 << 8));
            }
            for (bytes, reason) in self.incomplete.drain(..) {
                out.push(Deframed::Discarded { bytes: bytes.into(), reason: reason.to_string() });
            }
            let Some(packets) = step.packet else { return Ok(()) };
            let meta = PacketMeta::default()
                .with(META_SCID, MetaValue::U64(self.scid.into()))
                .with(META_VCID, MetaValue::U64(self.vcid.into()));
            out.push(Deframed::Packet { bytes: packets.into(), meta });
        }
    }
}

/// Space Packets (`SpacePacketFramerDeframer` after `SpacePacketSplitterFramerDeframer`
/// of the Python GDS).
pub struct SpacePacketLayer {
    /// True when the input is a byte stream: an incomplete packet waits for more bytes.
    /// False when an outer layer delivers whole packets: what is left over is discarded.
    stream: bool,
    apids: Apids,
    counts: stage::SequenceCounts,
    sent: Sent,
}

/// The sequence counts of the packets sent on each application identifier that no received packet has
/// followed yet, oldest first.
type Sent = Arc<Mutex<HashMap<u16, VecDeque<u16>>>>;

impl SpacePacketLayer {
    fn stage(&self) -> Box<SpacePacketFraming> {
        Box::new(SpacePacketFraming {
            stream: self.stream,
            packet: SpacePacket::sharing(self.apids.clone(), self.counts.clone()),
            sent: self.sent.clone(),
            received: Default::default(),
            repeated: Default::default(),
        })
    }
}

/// The application identifiers of the dictionary. Without `ComCfg.Apid`, the packet type field is the
/// application identifier.
fn apids(dict: &Dictionary) -> Apids {
    match dict.types.get("ComCfg.Apid") {
        Some(Type::Enum { rep, constants, .. }) => match **rep {
            Type::Int { bits, .. } => Apids {
                width: usize::from(bits / 8),
                values: Some(constants.iter().map(|(_, value)| *value as u64).collect()),
            },
            _ => Apids::default(),
        },
        _ => match dict.config_type("FwPacketDescriptorType", Type::U16) {
            Type::Int { bits, .. } => Apids { width: usize::from(bits / 8), values: None },
            _ => Apids::default(),
        },
    }
}

impl FramingLayer for SpacePacketLayer {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        self.stage()
    }
    fn framer(&self) -> Box<dyn Frame> {
        self.stage()
    }
    fn trial_framer(&self) -> Box<dyn Frame> {
        // Counts of its own: a trial takes no count from the packets sent.
        Box::new(SpacePacketFraming {
            stream: self.stream,
            packet: SpacePacket::sharing(self.apids.clone(), Default::default()),
            sent: Default::default(),
            received: Default::default(),
            repeated: Default::default(),
        })
    }
}

struct SpacePacketFraming {
    stream: bool,
    packet: SpacePacket,
    sent: Sent,
    /// The last sequence count this connection received of each application identifier.
    received: HashMap<u16, u16>,
    /// The application identifiers whose last count was the one before it again, and was reported.
    repeated: HashSet<u16>,
}

impl SpacePacketFraming {
    /// The count `expected` after the last one received of `apid`, when `count` is another one and so tells
    /// of a gap. `Svc.Ccsds.ApidManager` of F Prime keeps one count per identifier for both directions and
    /// goes on from the count of the last packet it received: a count that follows one that was sent is no
    /// gap. A count that stays the same is reported once.
    fn gap(&mut self, apid: u16, count: u16) -> Option<u32> {
        let counts = stage::SEQUENCE_COUNT_MAXIMUM;
        let last = self.received.insert(apid, count)?;
        let expected = (u32::from(last) + 1) % counts;
        if count != last {
            self.repeated.remove(&apid);
        }
        if u32::from(count) == expected {
            return None;
        }
        let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        let sent = sent.entry(apid).or_default();
        if let Some(at) = sent.iter().position(|sent| (u32::from(*sent) + 1) % counts == u32::from(count)) {
            sent.drain(..=at);
            return None;
        }
        (count != last || self.repeated.insert(apid)).then_some(expected)
    }
}

impl Frame for SpacePacketFraming {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        let framed = self.packet.frame(packet).map_err(Error::Invalid)?;
        {
            let header = stage::SpacePacketHeader::parse(&framed);
            let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
            let sent = sent.entry(header.apid).or_default();
            // At most every count there is: an identifier nothing is received on (commands) keeps the last ones.
            if sent.len() == stage::SEQUENCE_COUNT_MAXIMUM as usize {
                sent.pop_front();
            }
            sent.push_back(header.seq_count);
        }
        out.put_slice(&framed);
        Ok(())
    }
}

impl Deframe for SpacePacketFraming {
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()> {
        let mut warnings = Vec::new();
        let discard = |bytes: Vec<u8>, out: &mut Vec<Deframed>| {
            if !bytes.is_empty() {
                out.push(Deframed::Discarded { bytes: bytes.into(), reason: "no telemetry Space Packet".into() });
            }
        };
        loop {
            let split = SpacePacketSplitter.deframe(input, &mut warnings);
            input.advance(split.consumed);
            discard(split.discarded, out);
            let Some(whole) = split.packet else { break };
            let step = self.packet.deframe(&whole, &mut warnings);
            discard(step.discarded, out);
            if let (Some(payload), Some(header)) = (step.packet, self.packet.last) {
                if let Some(expected) = self.gap(header.apid, header.seq_count) {
                    let packets = format!("Space Packets of APID {}", header.apid);
                    out.push(gap(packets, header.seq_count.into(), expected, stage::SEQUENCE_COUNT_MAXIMUM));
                }
                let meta = PacketMeta::default()
                    .with(META_APID, MetaValue::U64(header.apid.into()))
                    .with(META_SEQ_COUNT, MetaValue::U64(header.seq_count.into()));
                out.push(Deframed::Packet { bytes: Bytes::from(payload), meta });
            }
        }
        if !self.stream && !input.is_empty() {
            out.push(Deframed::Discarded { bytes: input.split().freeze(), reason: "incomplete Space Packet".into() });
        }
        warn(warnings);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_the_largest_packet_takes_no_sequence_count() {
        let counts = stage::SequenceCounts::default();
        let packets = SpacePacketLayer {
            stream: false,
            apids: Apids::default(),
            counts: counts.clone(),
            sent: Default::default(),
        };
        let dictionary = groundkit_core::testing::empty_dictionary();
        let frames = SpaceDataLinkLayer::new(&PluginConfig::default(), &dictionary).unwrap();
        let layers: Vec<Arc<dyn FramingLayer>> = vec![Arc::new(frames), Arc::new(packets)];
        // The TC frame carries at most 1016 bytes after its header; the space packet header takes 6.
        assert_eq!(groundkit_core::max_packet(&layers), Some(1010));
        assert!(counts.lock().unwrap().is_empty(), "a trial frame took a sequence count");
    }

    /// A TM frame of 32 bytes (24 of data) of spacecraft 0x44, virtual channel 1.
    fn tm(vc_count: u8, first_header_pointer: u16, field: &[u8]) -> Vec<u8> {
        assert_eq!(field.len(), 24);
        let mut frame = vec![0x04, 0x42, 0, vc_count];
        frame.extend_from_slice(&(0x1800 | first_header_pointer).to_be_bytes());
        frame.extend_from_slice(field);
        let crc = crc::Crc::<u16>::new(&crc::CRC_16_IBM_3740).checksum(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        frame
    }

    /// A telemetry Space Packet of `length` bytes in all, filled with `fill`.
    fn space_packet(apid: u16, length: usize, fill: u8) -> Vec<u8> {
        let mut packet = apid.to_be_bytes().to_vec();
        packet.extend_from_slice(&[0xC0, 0x00]);
        packet.extend_from_slice(&((length - 7) as u16).to_be_bytes());
        packet.resize(length, fill);
        packet
    }

    /// What the TM layer gives for these frames: the packet bytes, and what it discarded with the reason.
    fn deframed(frames: &[Vec<u8>]) -> (Vec<u8>, Vec<(Vec<u8>, String)>) {
        let mut cfg = PluginConfig::default();
        cfg.set("frame-size", "32");
        let layer = SpaceDataLinkLayer::new(&cfg, &groundkit_core::testing::empty_dictionary()).unwrap();
        let mut deframer = layer.deframer(&PeerInfo::default());
        let (mut packets, mut discarded) = (Vec::new(), Vec::new());
        for frame in frames {
            let (mut buffer, mut out) = (BytesMut::from(&frame[..]), Vec::new());
            deframer.deframe(&mut buffer, &mut out).unwrap();
            assert!(buffer.is_empty());
            for item in out {
                match item {
                    Deframed::Packet { bytes, .. } => packets.extend_from_slice(&bytes),
                    Deframed::Discarded { bytes, reason } => discarded.push((bytes.to_vec(), reason)),
                    Deframed::Gap { .. } => {}
                }
            }
        }
        (packets, discarded)
    }

    const NO_END: &str = "start of a packet whose end was not received";
    const NO_START: &str = "end of a packet whose start was not received";

    #[test]
    fn the_parts_of_a_packet_cut_by_a_lost_frame_are_discarded() {
        // A packet over frames 0 to 2; frame 1 is lost.
        let long = space_packet(1, 60, 0x5A);
        let after = space_packet(2, 12, 0xB2);
        let frames = [tm(0, 0, &long[..24]), tm(2, 12, &[&long[48..], &after[..]].concat())];
        let (packets, discarded) = deframed(&frames);
        assert_eq!(packets, after);
        assert_eq!(discarded, [(long[..24].to_vec(), NO_END.to_string()), (long[48..].to_vec(), NO_START.to_string())]);
    }

    #[test]
    fn the_end_of_a_packet_that_started_before_the_connection_is_discarded() {
        let after = space_packet(2, 12, 0xB2);
        let (packets, discarded) = deframed(&[tm(7, 12, &[&[0x5A; 12][..], &after[..]].concat())]);
        assert_eq!(packets, after);
        assert_eq!(discarded, [(vec![0x5A; 12], NO_START.to_string())]);
        // The same for a frame that holds only the middle of such a packet.
        let (packets, discarded) = deframed(&[tm(7, 0x7FF, &[0x5A; 24])]);
        assert_eq!((packets, discarded), (vec![], vec![(vec![0x5A; 24], NO_START.to_string())]));
    }

    #[test]
    fn a_frame_that_cannot_continue_the_pending_packet_discards_it() {
        let long = space_packet(1, 60, 0x5A);
        let start = tm(0, 0, &long[..24]);
        let pending = long[..24].to_vec();
        let idle = [0u8; 24];
        // Idle data where the packet should continue: the idle data itself is not a loss.
        let (_, discarded) = deframed(&[start.clone(), tm(1, 0x7FE, &idle)]);
        assert_eq!(discarded, [(pending.clone(), NO_END.to_string())]);
        // A first header pointer beyond the data field: the frame goes with the packet.
        let (_, discarded) = deframed(&[start.clone(), tm(1, 24, &idle)]);
        let reason = "first header pointer beyond the data field of the TM frame";
        assert_eq!(discarded, [([&pending[..], &idle[..]].concat(), reason.to_string())]);
        // The next packet starts where the pending one, by its length, does not end.
        let after = space_packet(2, 20, 0xB2);
        let (packets, discarded) = deframed(&[start, tm(1, 4, &[&long[24..28], &after[..]].concat())]);
        let reason = "first header pointer does not match the length of the pending packet";
        assert_eq!(packets, after);
        assert_eq!(discarded, [(long[..28].to_vec(), reason.to_string())]);
    }

    #[test]
    fn a_spanned_packet_above_the_maximum_size_is_discarded() {
        // A packet that says 65,542 bytes, the most a Space Packet has, and never ends.
        let mut frames = vec![tm(0, 0, &space_packet(1, 65_542, 0x5A)[..24])];
        frames.extend((1..=2730u32).map(|n| tm(n as u8, 0x7FF, &[0x5A; 24])));
        let (packets, discarded) = deframed(&frames);
        assert!(packets.is_empty());
        let lengths: Vec<(usize, &str)> = discarded.iter().map(|(bytes, reason)| (bytes.len(), &reason[..])).collect();
        assert_eq!(lengths, [(2731 * 24, "spanned packet above the maximum packet size")]);
    }

    fn layer(options: &[(&str, &str)], constant: Option<(&str, u64)>) -> Result<SpaceDataLinkLayer> {
        let mut cfg = PluginConfig::default();
        for (name, value) in options {
            cfg.set(name, value);
        }
        let constants = constant.map_or(String::new(), |(name, value)| {
            format!(r#"{{"kind":"constant","qualifiedName":"{name}","type":{{"name":"U64","kind":"integer","size":64,"signed":false}},"value":{value}}}"#)
        });
        let text = format!(
            r#"{{"typeDefinitions":[],"commands":[],"events":[],"telemetryChannels":[],"constants":[{constants}]}}"#
        );
        SpaceDataLinkLayer::new(&cfg, &Dictionary::parse("dictionary.json", &text).unwrap())
    }

    fn refusal(options: &[(&str, &str)], constant: Option<(&str, u64)>) -> String {
        layer(options, constant).err().unwrap_or_else(|| panic!("{options:?} {constant:?} is accepted")).to_string()
    }

    /// LNK-9: the deframer waits for a whole frame, so a size no frame has would keep every byte received.
    #[test]
    fn a_tm_frame_size_above_65535_is_refused_when_the_layer_is_built() {
        for size in ["65536", "1048576", "4294967295"] {
            let refused = refusal(&[("frame-size", size)], None);
            assert!(refused.contains("frame-size") && refused.contains("from 9 to 65535"), "{refused}");
        }
        for size in [65536, 1 << 20, 1 << 40] {
            let refused = refusal(&[], Some(("ComCfg.TmFrameFixedSize", size)));
            assert!(
                refused.contains("ComCfg.TmFrameFixedSize") && refused.contains("from 9 to 65535 bytes"),
                "{refused}"
            );
            assert!(refused.contains("--framing-ccsds-frame-size"), "{refused}");
        }

        assert_eq!(layer(&[("frame-size", "65535")], None).unwrap().frame_size, 65535);
        assert_eq!(layer(&[], Some(("ComCfg.TmFrameFixedSize", 65535))).unwrap().frame_size, 65535);
        // The option takes precedence over the dictionary, a wrong one included.
        assert_eq!(
            layer(&[("frame-size", "512")], Some(("ComCfg.TmFrameFixedSize", 1 << 40))).unwrap().frame_size,
            512
        );
    }

    /// One identifier of each kind serves both directions: it has to fit the TM frame and the TC frame.
    #[test]
    fn an_identifier_that_a_frame_cannot_carry_is_refused_when_the_layer_is_built() {
        for vcid in ["8", "9", "63"] {
            let refused = refusal(&[("vcid", vcid)], None);
            assert!(refused.contains("vcid") && refused.contains("from 0 to 7"), "{refused}");
            assert!(refused.contains("TM frame") && refused.contains("CCSDS 132.0-B"), "{refused}");
            assert!(refused.contains("0 to 63") && refused.contains("CCSDS 232.0-B"), "{refused}");
        }
        let refused = refusal(&[], Some(("ComCfg.SpacecraftId", 0x444)));
        assert!(refused.contains("ComCfg.SpacecraftId") && refused.contains("1092"), "{refused}");
        assert!(refused.contains("from 0 to 1023") && refused.contains("--framing-ccsds-scid"), "{refused}");
        assert!(refused.contains("CCSDS 132.0-B") && refused.contains("CCSDS 232.0-B"), "{refused}");
        let refused = refusal(&[("scid", "0x400")], None);
        assert!(refused.contains("from 1 to 1023") && refused.contains("CCSDS 132.0-B"), "{refused}");

        assert_eq!(layer(&[("vcid", "7")], None).unwrap().vcid, 7);
        assert_eq!(layer(&[("scid", "0x3FF")], None).unwrap().scid, 0x3FF);
        assert_eq!(layer(&[], Some(("ComCfg.SpacecraftId", 0x3FF))).unwrap().scid, 0x3FF);
        assert_eq!(layer(&[("scid", "0x44")], Some(("ComCfg.SpacecraftId", 0x444))).unwrap().scid, 0x44);
    }

    /// The gaps the layer reports for what is received, each call one read of the link.
    fn gaps(layer: &dyn FramingLayer, received: &[Vec<u8>]) -> Vec<String> {
        let mut deframer = layer.deframer(&PeerInfo::default());
        let mut gaps = Vec::new();
        for bytes in received {
            let (mut buffer, mut out) = (BytesMut::from(&bytes[..]), Vec::new());
            deframer.deframe(&mut buffer, &mut out).unwrap();
            gaps.extend(out.into_iter().filter_map(|item| match item {
                Deframed::Gap { reason } => Some(reason),
                _ => None,
            }));
        }
        gaps
    }

    #[test]
    fn a_tm_frame_count_that_does_not_follow_the_last_one_is_reported() {
        let mut cfg = PluginConfig::default();
        cfg.set("frame-size", "32");
        let layer = SpaceDataLinkLayer::new(&cfg, &groundkit_core::testing::empty_dictionary()).unwrap();
        let frames = |counts: &[u8]| -> Vec<Vec<u8>> {
            counts
                .iter()
                .map(|count| tm(*count, 0, &[space_packet(1, 12, 0x5A), space_packet(2, 12, 0xB2)].concat()))
                .collect()
        };
        let of = "TM frames of virtual channel 1: count";
        // The first frame of a connection follows none; the count goes from 255 to 0.
        assert_eq!(gaps(&layer, &frames(&[254, 255, 0, 1])), [""; 0]);
        // Three frames lost, without a packet cut by the loss.
        assert_eq!(gaps(&layer, &frames(&[7, 11, 12])), [format!("{of} 11 received, 8 expected (3 missing)")]);
        assert_eq!(gaps(&layer, &frames(&[255, 2])), [format!("{of} 2 received, 0 expected (2 missing)")]);
        // A frame received twice; two frames swapped.
        assert_eq!(
            gaps(&layer, &frames(&[7, 7, 8])),
            [format!("{of} 7 received, 8 expected (repeated or out of order)")]
        );
        assert_eq!(
            gaps(&layer, &frames(&[5, 7, 6, 8])),
            [
                format!("{of} 7 received, 6 expected (1 missing)"),
                format!("{of} 6 received, 8 expected (repeated or out of order)"),
                format!("{of} 8 received, 7 expected (1 missing)"),
            ]
        );
        // Every packet of the frames is given: a gap drops nothing.
        let (packets, discarded) = deframed(&frames(&[5, 7, 6, 8, 8]));
        assert_eq!((packets.len(), discarded), (5 * 24, vec![]));
    }

    #[test]
    fn a_sequence_count_that_does_not_follow_the_last_one_of_its_identifier_is_reported() {
        let layer = SpacePacketLayer {
            stream: false,
            apids: Apids::default(),
            counts: Default::default(),
            sent: Default::default(),
        };
        let packet = |apid: u16, count: u16| {
            let mut packet = space_packet(apid, 12, 0x5A);
            packet[2..4].copy_from_slice(&(0xC000 | count).to_be_bytes());
            packet
        };
        let of = |apid: u16| format!("Space Packets of APID {apid}: count");
        // The first packet of an identifier in a connection follows none; the count goes from 16383 to 0.
        let received = [packet(1, 16382), packet(2, 40), packet(1, 16383), packet(1, 0), packet(2, 41)];
        assert_eq!(gaps(&layer, &received), [""; 0]);
        let received = [packet(1, 16), packet(2, 40), packet(1, 19), packet(2, 41), packet(1, 19), packet(1, 20)];
        assert_eq!(
            gaps(&layer, &received),
            [
                format!("{} 19 received, 17 expected (2 missing)", of(1)),
                format!("{} 19 received, 20 expected (repeated or out of order)", of(1)),
            ]
        );
        // A peer that does not count: the count that stays is reported once, until it moves again.
        let received = [packet(4, 0), packet(4, 0), packet(4, 0), packet(4, 0), packet(4, 1), packet(4, 1)];
        assert_eq!(
            gaps(&layer, &received),
            [
                format!("{} 0 received, 1 expected (repeated or out of order)", of(4)),
                format!("{} 1 received, 2 expected (repeated or out of order)", of(4)),
            ]
        );
    }

    /// `Svc.Ccsds.ApidManager` of F Prime has one count per identifier for both directions: after a packet
    /// it received, the next one it sends has the count that follows, which is not a loss.
    #[test]
    fn a_sequence_count_that_follows_one_sent_on_its_identifier_is_not_reported() {
        let layer = SpacePacketLayer {
            stream: false,
            apids: Apids::default(),
            counts: Default::default(),
            sent: Default::default(),
        };
        let mut deframer = layer.deframer(&PeerInfo::default());
        let mut framer = layer.framer();
        let mut receive = |count: u16| {
            let mut packet = space_packet(3, 12, 0x5A);
            packet[2..4].copy_from_slice(&(0xC000 | count).to_be_bytes());
            let mut out = Vec::new();
            deframer.deframe(&mut BytesMut::from(&packet[..]), &mut out).unwrap();
            out.into_iter()
                .filter_map(|item| if let Deframed::Gap { reason } = item { Some(reason) } else { None })
                .collect::<Vec<_>>()
        };
        let mut send = || {
            let mut out = BytesMut::new();
            framer.frame(&[0, 3, 0xAA], &PacketMeta::default(), &mut out).unwrap();
            u16::from_be_bytes([out[2], out[3]]) & 0x3FFF
        };
        let none: [&str; 0] = [];
        // Received up to 8; 9, 10 and 11 are sent; the flight side goes on with 12.
        assert_eq!((receive(7), receive(8)), (vec![], vec![]));
        assert_eq!([send(), send(), send()], [9, 10, 11]);
        assert_eq!(receive(12), none);
        assert_eq!(receive(13), none);
        // Both sides send at once: the flight side sent 14 before it received the 14 of the ground, then 15.
        assert_eq!(send(), 14);
        assert_eq!((receive(14), receive(15)), (vec![], vec![]));
        // A count that follows neither the last one received nor one that was sent is a gap, also after one
        // that was sent has been followed.
        assert_eq!(receive(18), ["Space Packets of APID 3: count 18 received, 16 expected (2 missing)"]);
        assert_eq!(receive(16), ["Space Packets of APID 3: count 16 received, 19 expected (repeated or out of order)"]);
    }
}
