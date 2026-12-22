//! Whatever bytes the link delivers, no framing layer and no decoder of the stock binary panics:
//! they are discarded or reported as a decode error.

use groundkit_core::bytes::BytesMut;
use groundkit_core::dictionary::Type;
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{Config, Dictionary, PacketMeta, PacketType, PeerInfo, PluginConfig, Registry};
use proptest::prelude::*;
use std::collections::BTreeSet;

const DICTIONARY: &str = include_str!("../../../tests/data/dictionary.json");
const REF_DICTIONARY: &str = include_str!("../../../fixtures/dictionary/RefTopologyDictionary.json");

fn stock() -> (Registry, Dictionary) {
    let mut registry = Registry::new();
    for plugin in groundkit::default_plugins() {
        registry.register(plugin.as_ref()).unwrap();
    }
    (registry, Dictionary::parse("dictionary.json", DICTIONARY).unwrap())
}

/// Bytes that are mostly noise, with the words framers and decoders look for mixed in.
fn hostile() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..64),
        Just(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        Just(vec![0x1A, 0xCF, 0xFC, 0x1D]),
        (0u8..6).prop_map(|packet_type| vec![0, packet_type]),
        Just(vec![0xFF; 6]),
        Just(vec![0; 8]),
    ];
    proptest::collection::vec(piece, 0..40).prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn no_framing_layer_panics_on_bytes_from_the_link(input in hostile(), step in 1usize..300) {
        let (registry, dictionary) = stock();
        for (name, (_, factory)) in &registry.framing_layers {
            let layer = factory(&PluginConfig::default(), &dictionary).expect("layer");
            let mut deframer = layer.deframer(&PeerInfo::default());
            let (mut buffer, mut out) = (BytesMut::new(), Vec::new());
            for piece in input.chunks(step) {
                buffer.extend_from_slice(piece);
                // An error is an answer; a panic is not.
                let _ = deframer.deframe(&mut buffer, &mut out);
                prop_assert!(buffer.len() <= input.len(), "{name} grows its input");
            }
        }
    }
}

/// A value of the type, as `Dictionary::encode` takes it.
fn value(ty: &Type) -> Value {
    match ty {
        Type::Int { .. } => json!(1),
        Type::Float { .. } => json!(1.5),
        Type::Bool => json!(true),
        Type::String { max } => json!("text"[..4.min(*max)]),
        Type::Enum { constants, .. } => json!(constants[0].0),
        Type::Array { size, element, .. } => json!(vec![value(element); *size]),
        Type::Struct { members, .. } => Value::Object(
            members
                .iter()
                .map(|m| (m.name.clone(), m.count.map_or_else(|| value(&m.ty), |n| json!(vec![value(&m.ty); n]))))
                .collect(),
        ),
    }
}

fn kinds(ty: &Type, seen: &mut BTreeSet<&'static str>) {
    let kind = match ty {
        Type::Int { bits: 64, .. } => "64 bits",
        Type::Int { .. } => "integer",
        Type::Float { .. } => "float",
        Type::Bool => "boolean",
        Type::String { .. } => "string",
        Type::Enum { .. } => "enum",
        Type::Array { element, .. } => {
            kinds(element, seen);
            "array"
        }
        Type::Struct { members, .. } => {
            members.iter().for_each(|m| kinds(&m.ty, seen));
            "struct"
        }
    };
    seen.insert(kind);
}

/// One well-formed packet for each event, each channel and each telemetry packet of the dictionary of `Ref`.
fn packets(dictionary: &Dictionary) -> (Vec<(PacketType, Vec<u8>)>, BTreeSet<&'static str>) {
    let (mut packets, mut seen) = (Vec::new(), BTreeSet::new());
    let field = |out: &mut Vec<u8>, name: &str, default: Type, value: u32| {
        dictionary.encode(&dictionary.config_type(name, default), &json!(value), out).unwrap()
    };
    let start = |packet_type: PacketType, id_type: &str, id: u32| {
        let mut out = Vec::new();
        field(&mut out, "FwPacketDescriptorType", Type::U16, packet_type.0);
        field(&mut out, id_type, Type::U32, id);
        field(&mut out, "FwTimeBaseStoreType", Type::U16, 2);
        field(&mut out, "FwTimeContextStoreType", Type::U8, 0);
        out.extend_from_slice(&[0, 0, 0, 9, 0, 0, 0, 7]);
        out
    };
    for event in &dictionary.events {
        let mut packet = start(PacketType::EVENT, "FwEventIdType", event.id);
        for param in &event.params {
            dictionary.encode(&param.ty, &value(&param.ty), &mut packet).unwrap();
            kinds(&param.ty, &mut seen);
        }
        packets.push((PacketType::EVENT, packet));
    }
    for channel in &dictionary.channels {
        let mut packet = start(PacketType::TELEMETRY, "FwChanIdType", channel.id);
        dictionary.encode(&channel.ty, &value(&channel.ty), &mut packet).unwrap();
        kinds(&channel.ty, &mut seen);
        packets.push((PacketType::TELEMETRY, packet));
    }
    for set in dictionary.json["telemetryPacketSets"][0]["members"].as_array().unwrap() {
        // The packet `Empty` of Ref has no channel and gives no record: nothing of it to damage.
        if set["members"].as_array().unwrap().is_empty() {
            continue;
        }
        let id = set["id"].as_u64().unwrap() as u32;
        let mut packet = start(PacketType::PACKETIZED_TELEMETRY, "FwTlmPacketizeIdType", id);
        for channel in dictionary.packet(id).unwrap() {
            let slot = packet.len() + dictionary.max_size(&channel.ty);
            dictionary.encode(&channel.ty, &value(&channel.ty), &mut packet).unwrap();
            packet.resize(slot, 0);
        }
        packets.push((PacketType::PACKETIZED_TELEMETRY, packet));
    }
    (packets, seen)
}

/// MNT-6, LNK-9: packets that reach the decoding of every argument and value, then the same packets cut at
/// every length and with every byte changed, give records or an error and never a panic.
#[test]
fn no_decoder_panics_on_a_damaged_packet_of_the_dictionary() {
    let registry = stock().0;
    let dictionary = Dictionary::parse("RefTopologyDictionary.json", REF_DICTIONARY).unwrap();
    let decoders = registry.build_decoders(&Config::default()).unwrap();
    let decode = |packet: &[u8]| {
        // An error is an answer; a panic is not.
        decoders
            .iter()
            .filter_map(|(_, decoder)| decoder.decode(packet, &PacketMeta::default(), &dictionary).ok())
            .count()
    };
    let (packets, seen) = packets(&dictionary);
    // The packets are not shallow: every kind of type is in them, and each one decodes before it is damaged.
    assert_eq!(Vec::from_iter(seen), ["64 bits", "array", "boolean", "enum", "float", "integer", "string", "struct"]);
    assert!(packets.len() > 300, "{} packets", packets.len());
    for (packet_type, packet) in packets {
        let decoder = decoders.iter().find(|(_, d)| d.matches().packet_type == Some(packet_type)).unwrap();
        let records = decoder.1.decode(&packet, &PacketMeta::default(), &dictionary);
        assert!(records.as_ref().is_ok_and(|records| !records.is_empty()), "{packet:02x?}: {:?}", records.err());
        for length in 0..packet.len() {
            decode(&packet[..length]);
        }
        for at in 0..packet.len() {
            for byte in [!packet[at], 0, 0xFF, packet[at] ^ 0x80, packet[at].wrapping_add(1)] {
                let mut damaged = packet.clone();
                damaged[at] = byte;
                decode(&damaged);
            }
        }
        // Longer than it should be: what follows is read as another item, or refused.
        decode(&[packet.as_slice(), &[0xFF; 9]].concat());
        decode(&[packet.as_slice(), packet.as_slice()].concat());
    }
}
