use bytes::BytesMut;
use groundkit_core::testing::empty_dictionary;
use groundkit_core::{Deframed, Dictionary, FramingLayer, PeerInfo, PluginConfig, Registry};
use groundkit_framing_fprime::FprimeFraming;

/// The layer as the GDS builds it, with `--framing-fprime-flight-frame-size` when given.
fn layer(flight_frame_size: Option<&str>, dictionary: &Dictionary) -> FprimeFraming {
    let mut cfg = PluginConfig::default();
    if let Some(size) = flight_frame_size {
        cfg.set("flight-frame-size", size);
    }
    FprimeFraming::new(&cfg, dictionary).unwrap()
}

fn frame(packet: &[u8]) -> Vec<u8> {
    let mut out = BytesMut::new();
    // The largest frame of the framing itself, not the 2048 bytes of stock flight software.
    layer(Some("4107"), &empty_dictionary()).framer().frame(packet, &Default::default(), &mut out).unwrap();
    out.to_vec()
}

/// Feed the input in pieces of `step` bytes; return (packets, discarded bytes, reasons).
fn deframe(input: &[u8], step: usize) -> (Vec<Vec<u8>>, Vec<u8>, Vec<String>) {
    let mut deframer = layer(None, &empty_dictionary()).deframer(&PeerInfo::default());
    let (mut buf, mut out) = (BytesMut::new(), Vec::new());
    for piece in input.chunks(step) {
        buf.extend_from_slice(piece);
        deframer.deframe(&mut buf, &mut out).unwrap();
    }
    let (mut packets, mut discarded, mut reasons) = (Vec::new(), Vec::new(), Vec::new());
    for item in out {
        match item {
            Deframed::Packet { bytes, meta } => {
                assert!(meta.0.is_empty());
                packets.push(bytes.to_vec());
            }
            Deframed::Discarded { bytes, reason } => {
                discarded.extend_from_slice(&bytes);
                reasons.push(reason);
            }
            Deframed::Gap { reason } => panic!("{reason}"),
        }
    }
    (packets, discarded, reasons)
}

#[test]
fn frame_has_start_word_length_packet_and_crc32() {
    // CRC-32 of DE AD BE EF 00 00 00 03 01 02 03, as zlib.crc32 computes it.
    let expected = [0xDE, 0xAD, 0xBE, 0xEF, 0, 0, 0, 3, 1, 2, 3, 0x08, 0x16, 0x29, 0x13];
    assert_eq!(frame(&[1, 2, 3]), expected);
    let (packets, discarded, _) = deframe(&frame(&[1, 2, 3]), 15);
    assert_eq!((packets, discarded), (vec![vec![1, 2, 3]], vec![]));
}

#[test]
fn frames_are_found_whatever_the_read_boundaries() {
    let mut input = frame(b"first");
    input.extend(frame(b""));
    input.extend(frame(&[0xDE, 0xAD, 0xBE, 0xEF]));
    for step in [1, 2, 3, 7, input.len()] {
        let (packets, discarded, _) = deframe(&input, step);
        assert_eq!(packets, [b"first".to_vec(), vec![], vec![0xDE, 0xAD, 0xBE, 0xEF]], "step {step}");
        assert!(discarded.is_empty());
    }
}

#[test]
fn bytes_outside_frames_are_discarded_and_framing_recovers() {
    let mut input = b"junk".to_vec();
    input.extend(frame(b"one"));
    input.extend([0xDE, 0xAD, 0x00]);
    input.extend(frame(b"two"));
    for step in [1, 5, input.len()] {
        let (packets, discarded, reasons) = deframe(&input, step);
        assert_eq!(packets, [b"one".to_vec(), b"two".to_vec()], "step {step}");
        assert_eq!(discarded, b"junk\xDE\xAD\x00");
        assert!(reasons.iter().all(|r| *r == "no start word"));
    }
}

#[test]
fn a_corrupted_frame_is_discarded_and_the_next_one_is_kept() {
    let mut bad = frame(b"bad");
    bad[9] ^= 0xFF;
    let mut input = bad.clone();
    input.extend(frame(b"good"));
    let (packets, discarded, reasons) = deframe(&input, input.len());
    assert_eq!(packets, [b"good".to_vec()]);
    assert_eq!(discarded, bad);
    assert_eq!(reasons[0], "checksum mismatch");
}

#[test]
fn an_impossible_length_is_not_waited_for() {
    let mut input = vec![0xDE, 0xAD, 0xBE, 0xEF, 0xFF, 0xFF, 0xFF, 0xFF];
    input.extend(frame(b"ok"));
    let (packets, discarded, _) = deframe(&input, input.len());
    assert_eq!(packets, [b"ok".to_vec()]);
    assert_eq!(discarded.len(), 8);
}

#[test]
fn plugin_registers_layer_and_profile() {
    let mut registry = Registry::new();
    registry.register(&groundkit_framing_fprime::FprimeFramingPlugin).unwrap();
    assert_eq!(registry.framing_profiles["fprime"], ["fprime"]);
    registry.check().unwrap();
}

#[test]
fn the_largest_packet_is_4095_bytes_in_both_directions() {
    let largest = vec![7u8; 4095];
    let framed = frame(&largest);
    assert_eq!(deframe(&framed, 1000).0, [largest]);
    // One byte more would be taken for noise by the receiver: refused when sending.
    let mut out = BytesMut::new();
    let refused = layer(None, &empty_dictionary()).framer().frame(&[7u8; 4096], &Default::default(), &mut out);
    assert!(matches!(refused, Err(groundkit_core::Error::Invalid(_))), "{refused:?}");
    assert!(out.is_empty());
    // A received length of 4,096 is not a frame.
    let mut input = vec![0xDE, 0xAD, 0xBE, 0xEF, 0, 0, 0x10, 0];
    input.extend(frame(b"ok"));
    let (packets, discarded, _) = deframe(&input, 3);
    assert_eq!((packets, discarded.len()), (vec![b"ok".to_vec()], 8));
}

#[test]
fn a_start_word_split_across_reads_and_a_false_start_are_handled() {
    let mut input = vec![0xDE, 0xAD, 0xDE, 0xAD, 0xBE];
    input.extend(frame(b"one"));
    for step in 1..=7 {
        let (packets, discarded, _) = deframe(&input, step);
        assert_eq!((packets, discarded), (vec![b"one".to_vec()], vec![0xDE, 0xAD, 0xDE, 0xAD, 0xBE]), "step {step}");
    }
}

#[test]
fn a_frame_larger_than_the_flight_software_accepts_is_not_sent() {
    let sent = |size: Option<&str>, packet: usize| {
        layer(size, &empty_dictionary())
            .framer()
            .frame(&vec![0; packet], &Default::default(), &mut BytesMut::new())
            .is_ok()
    };
    // Stock: frames of 2048 bytes, 12 of them around the packet.
    assert!(sent(None, 2036) && !sent(None, 2037));
    assert!(sent(Some("100"), 88) && !sent(Some("100"), 89));
    assert!(sent(Some("4107"), 4095) && !sent(Some("4107"), 4096));
}

/// The layer with `--framing-fprime-start-word`.
fn layer_with_start_word(word: &str) -> groundkit_core::Result<FprimeFraming> {
    let mut cfg = PluginConfig::default();
    cfg.set("start-word", word);
    FprimeFraming::new(&cfg, &empty_dictionary())
}

#[test]
fn the_start_word_option_is_the_word_sent_and_the_only_one_taken() {
    // CRC-32 of DE CA FB AD 00 00 00 03 01 02 03, as zlib.crc32 computes it.
    let expected = [0xDE, 0xCA, 0xFB, 0xAD, 0, 0, 0, 3, 1, 2, 3, 0xC4, 0x90, 0xB5, 0xC2];
    // 3737844653 is 0xDECAFBAD.
    for word in ["0xDECAFBAD", "0Xdecafbad", "3737844653"] {
        let layer = layer_with_start_word(word).unwrap();
        let mut sent = BytesMut::new();
        layer.framer().frame(&[1, 2, 3], &Default::default(), &mut sent).unwrap();
        assert_eq!(sent.to_vec(), expected, "{word}");

        // A frame under the word of F Prime is not one of this link; the frame after it is.
        let mut input = BytesMut::from(&frame(&[9, 9])[..]);
        input.extend_from_slice(&expected);
        let (mut deframer, mut out) = (layer.deframer(&PeerInfo::default()), Vec::new());
        deframer.deframe(&mut input, &mut out).unwrap();
        let packets: Vec<_> = out
            .iter()
            .filter_map(|item| matches!(item, Deframed::Packet { bytes, .. } if bytes[..] == [1, 2, 3]).then_some(()))
            .collect();
        let discarded: usize =
            out.iter().map(|item| if let Deframed::Discarded { bytes, .. } = item { bytes.len() } else { 0 }).sum();
        assert_eq!((out.len(), packets.len(), discarded), (2, 1, frame(&[9, 9]).len()), "{word}");
    }
    // Without the option, and with the word of F Prime given, the frame is the stock one.
    let mut sent = BytesMut::new();
    layer_with_start_word("0xDEADBEEF").unwrap().framer().frame(&[1, 2, 3], &Default::default(), &mut sent).unwrap();
    assert_eq!(sent.to_vec(), frame(&[1, 2, 3]));
    // A word of zero is a word.
    let mut sent = BytesMut::new();
    layer_with_start_word("0").unwrap().framer().frame(&[], &Default::default(), &mut sent).unwrap();
    assert_eq!(sent[..4], [0, 0, 0, 0]);
}

#[test]
fn a_start_word_that_is_not_four_bytes_is_refused_when_the_layer_is_built() {
    for word in ["", "decaf", "DECAFBAD", "0x", "0x1DECAFBAD", "4294967296", "-1", "+1", "0x+1", "0x-1", "1.5", " 1"] {
        let refused = layer_with_start_word(word).err().expect(word).to_string();
        assert!(refused.contains("start-word") && refused.contains(&format!("\"{word}\"")), "{refused}");
    }
}

#[test]
fn a_flight_frame_size_that_cannot_be_used_is_refused_when_the_layer_is_built() {
    for size in ["abc", "12", "4108"] {
        let mut cfg = PluginConfig::default();
        cfg.set("flight-frame-size", size);
        let refused = FprimeFraming::new(&cfg, &empty_dictionary()).err().expect(size).to_string();
        assert!(refused.contains("flight-frame-size"), "{refused}");
    }
}

#[test]
fn the_flight_frame_size_comes_from_the_dictionary_when_it_holds_the_constant() {
    let text = include_str!("../../../tests/data/dictionary.json");
    let mut json: groundkit_core::serde_json::Value = groundkit_core::serde_json::from_str(text).unwrap();
    let stock = groundkit_core::Dictionary::parse("dictionary.json", text).unwrap();
    assert!(layer(None, &stock).limit().unwrap().contains("2048 bytes, frameAccumulatorSize of ComFprime"));

    let constant = groundkit_core::serde_json::json!({
        "kind": "constant", "qualifiedName": "ComFprimeConfig.BuffMgr.frameAccumulatorSize",
        "type": {"name": "U64", "kind": "integer", "size": 64, "signed": false}, "value": 1024
    });
    match json["constants"].as_array_mut() {
        Some(constants) => constants.push(constant),
        None => json["constants"] = groundkit_core::serde_json::json!([constant]),
    }
    let dictionary = groundkit_core::Dictionary::parse("dictionary.json", &json.to_string()).unwrap();
    let sent = |size: Option<&str>, packet: usize| {
        layer(size, &dictionary).framer().frame(&vec![0; packet], &Default::default(), &mut BytesMut::new()).is_ok()
    };
    assert!(sent(None, 1012) && !sent(None, 1013));
    assert!(layer(None, &dictionary).limit().unwrap().contains("1024 bytes"));
    // The option, when given, is what counts.
    assert!(sent(Some("2048"), 2036) && !sent(Some("2048"), 2037));
}
