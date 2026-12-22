use groundkit_core::serde_json::json;
use groundkit_core::testing::FakeGds;
use groundkit_core::Dictionary;

const DICTIONARY: &str = include_str!("../../../tests/data/dictionary.json");
const TIME: [u8; 11] = [0, 2, 0, 0, 0, 0, 100, 0, 0, 0, 7];

async fn gds() -> FakeGds {
    let dictionary = Dictionary::parse("dictionary.json", DICTIONARY).unwrap();
    FakeGds::start(&[&groundkit_channels::ChannelsPlugin], dictionary).await.unwrap()
}

fn channel(id: u16, value: &[u8]) -> Vec<u8> {
    [&[0, 1, 0, 0][..], &id.to_be_bytes(), &TIME, value].concat()
}

#[tokio::test]
async fn channel_packets_become_samples() {
    let gds = gds().await;
    gds.receive(&channel(768, &[0, 0, 1, 0])).await;
    gds.receive(&channel(769, &21.5f32.to_be_bytes())).await;
    gds.receive(&channel(770, &[0, 2, b'o', b'k'])).await;
    gds.receive(&channel(999, &[])).await;
    gds.receive(&channel(768, &[0, 0, 1])).await;
    // Several samples in one packet.
    let second = &channel(769, &21.5f32.to_be_bytes())[2..];
    gds.receive(&[&channel(768, &[0, 0, 1, 0])[..], second].concat()).await;

    let samples = gds.records(&["fprime.channel"]).await;
    let bodies: Vec<_> = samples.iter().map(|r| r.body.clone()).collect();
    assert_eq!(
        bodies,
        [
            json!({"name": "T.c.Count", "value": 256, "display_text": "256"}),
            json!({"name": "T.c.Temp", "value": 21.5, "display_text": "21.5 C"}),
            json!({"name": "T.c.Label", "value": "ok", "display_text": "ok"}),
            json!({"name": "T.c.Count", "value": 256, "display_text": "256"}),
            json!({"name": "T.c.Temp", "value": 21.5, "display_text": "21.5 C"}),
        ]
    );
    assert_eq!(samples[0].id, Some(768));
    assert_eq!(samples[0].flight_time.unwrap().seconds, 100);
    assert_eq!(samples[4].raw.as_ref(), second);
    assert_eq!(samples[0].raw.as_ref(), &channel(768, &[0, 0, 1, 0])[2..]);
    assert_eq!(gds.records(&["gds.decode_error"]).await.len(), 2);

    // A good sample followed by bytes that are not one: the sample is kept.
    gds.receive(&[&channel(768, &[0, 0, 0, 5])[..], &[9, 9, 9]].concat()).await;
    let samples = gds.records(&["fprime.channel"]).await;
    assert_eq!(samples.len(), 6);
    assert_eq!(samples[5].body["value"], 5);
    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors.len(), 3);
    assert_eq!((errors[2].raw.as_ref(), &errors[2].body["partial"]), (&[9, 9, 9][..], &json!(true)));
}

#[tokio::test]
async fn a_telemetry_packet_becomes_one_sample_per_channel() {
    let gds = gds().await;
    // Packet 1: Label in a slot of 2 + 8 bytes, Count, Temp.
    let label = [0, 2, b'h', b'i', 0, 0, 0, 0, 0, 0];
    let values = [&label[..], &[0, 0, 0, 9], &1.25f32.to_be_bytes()].concat();
    let packet = [&[0, 4, 0, 1][..], &TIME, &values].concat();
    gds.receive(&packet).await;
    gds.receive(&[&[0, 4, 0, 7][..], &TIME].concat()).await; // unknown packet
    gds.receive(&packet[..packet.len() - 1]).await; // truncated

    let samples = gds.records(&["fprime.channel"]).await;
    let got: Vec<_> = samples.iter().map(|r| (r.id.unwrap(), r.body["value"].clone())).collect();
    assert_eq!(got, [(770, json!("hi")), (768, json!(9)), (769, json!(1.25))]);
    // The layout of a sample of a channel packet: identifier, time tag, value.
    assert_eq!(samples[1].raw.as_ref(), [&[0, 0, 3, 0][..], &TIME, &[0, 0, 0, 9]].concat());
    assert_eq!(samples[0].raw.as_ref(), [&[0, 0, 3, 2][..], &TIME, &[0, 2, b'h', b'i']].concat());
    assert!(samples.iter().all(|r| r.flight_time.unwrap().microseconds == 7));

    // Current state: the latest sample of each channel.
    gds.receive(&channel(768, &[0, 0, 0, 10])).await;
    let query = groundkit_core::Query { kinds: vec!["fprime.channel".into()], ..Default::default() };
    let latest = gds.core.records.latest(query).await.unwrap().records;
    let got: Vec<_> = latest.iter().map(|r| (r.id.unwrap(), r.body["value"].clone())).collect();
    assert_eq!(got, [(770, json!("hi")), (769, json!(1.25)), (768, json!(10))]);

    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors[0].body["reason"], "telemetry packet 7 is not in the dictionary");
    assert_eq!(
        errors[1].body["reason"],
        "telemetry packet 1 holds 17 bytes of values, its channels in the dictionary take 18"
    );
    assert_eq!(errors.len(), 2);
}

/// The dictionary with a 32-bit time base and a 16-bit time context.
fn wide_time() -> Dictionary {
    let mut json: groundkit_core::serde_json::Value = groundkit_core::serde_json::from_str(DICTIONARY).unwrap();
    let types = json["typeDefinitions"].as_array_mut().unwrap();
    for (name, bits) in [("FwTimeBaseStoreType", 32), ("FwTimeContextStoreType", 16)] {
        let ty = json!({"name": format!("U{bits}"), "kind": "integer", "size": bits, "signed": false});
        types.push(json!({"kind": "alias", "qualifiedName": name, "type": ty, "underlyingType": ty}));
    }
    Dictionary::parse("wide.json", &json.to_string()).unwrap()
}

/// Time tag of `wide_time`: base 0x00010002, context 0x0102, 1000 s, 500 µs.
const WIDE_TIME: [u8; 14] = [0, 1, 0, 2, 1, 2, 0, 0, 3, 0xE8, 0, 0, 1, 0xF4];

#[tokio::test]
async fn a_time_base_and_context_wider_than_the_defaults_are_kept() {
    let gds = FakeGds::start(&[&groundkit_channels::ChannelsPlugin], wide_time()).await.unwrap();
    gds.receive(&[&[0, 1, 0, 0, 3, 0][..], &WIDE_TIME, &[0, 0, 1, 0]].concat()).await;
    let samples = gds.records(&["fprime.channel"]).await;
    assert_eq!(samples.len(), 1);
    let time = samples[0].flight_time.unwrap();
    assert_eq!(
        (u64::from(time.base), u64::from(time.context), time.seconds, time.microseconds),
        (65538, 258, 1000, 500)
    );
    assert_eq!(samples[0].body["value"], 256);
}

/// The dictionary of a project that gives the packet types other values than F Prime does.
fn other_packet_types() -> Dictionary {
    let mut json: groundkit_core::serde_json::Value = groundkit_core::serde_json::from_str(DICTIONARY).unwrap();
    let constant = |name: &str, value: u32| json!({"name": name, "value": value});
    json["typeDefinitions"].as_array_mut().unwrap().push(json!({
        "kind": "enum",
        "qualifiedName": "ComCfg.Apid",
        "representationType": {"name": "U16", "kind": "integer", "size": 16, "signed": false},
        "enumeratedConstants": [
            constant("FW_PACKET_COMMAND", 16),
            constant("FW_PACKET_TELEM", 1),
            constant("FW_PACKET_LOG", 2),
            constant("FW_PACKET_FILE", 3),
            constant("FW_PACKET_PACKETIZED_TLM", 32),
        ],
        "default": "ComCfg.Apid.FW_PACKET_COMMAND",
    }));
    Dictionary::parse("apid.json", &json.to_string()).unwrap()
}

#[tokio::test]
async fn a_telemetry_packet_has_the_packet_type_the_dictionary_gives_it() {
    let gds = FakeGds::start(&[&groundkit_channels::ChannelsPlugin], other_packet_types()).await.unwrap();
    let label = [0, 2, b'h', b'i', 0, 0, 0, 0, 0, 0];
    let values = [&label[..], &[0, 0, 0, 9], &1.25f32.to_be_bytes()].concat();
    // `FW_PACKET_PACKETIZED_TLM` is 32 in this dictionary: 4 is no packet type of it.
    gds.receive(&[&[0, 32, 0, 1][..], &TIME, &values].concat()).await;
    gds.receive(&[&[0, 4, 0, 1][..], &TIME, &values].concat()).await;
    // A type the dictionary leaves at its usual value.
    gds.receive(&channel(768, &[0, 0, 0, 10])).await;

    let samples = gds.records(&["fprime.channel"]).await;
    let got: Vec<_> = samples.iter().map(|r| (r.id.unwrap(), r.body["value"].clone())).collect();
    assert_eq!(got, [(770, json!("hi")), (768, json!(9)), (769, json!(1.25)), (768, json!(10))]);
    let unknown = gds.records(&["gds.unknown_packet"]).await;
    assert_eq!(unknown.iter().map(|r| r.body["packet_type"].clone()).collect::<Vec<_>>(), [json!(4)]);
}

/// The test dictionary changed by `change`.
fn dictionary_with(change: impl FnOnce(&mut groundkit_core::serde_json::Value)) -> Dictionary {
    let mut json = groundkit_core::serde_json::from_str(DICTIONARY).unwrap();
    change(&mut json);
    Dictionary::parse("changed.json", &json.to_string()).unwrap()
}

/// The flight software sends a packet once one of its channels was written; the others are zeros.
#[tokio::test]
async fn a_channel_that_does_not_decode_keeps_the_others_of_its_telemetry_packet() {
    let dictionary = dictionary_with(|json| {
        // T.Mode without a constant 0, and a channel of it second in packet 1.
        json["typeDefinitions"][1]["enumeratedConstants"] =
            json!([{"name": "ON", "value": 1}, {"name": "SAFE", "value": 2}]);
        json["typeDefinitions"][1]["default"] = json!("T.Mode.ON");
        json["commands"] = json!([]);
        json["telemetryChannels"].as_array_mut().unwrap().push(json!({
            "name": "T.c.Mode", "type": {"name": "T.Mode", "kind": "qualifiedIdentifier"}, "id": 771,
            "telemetryUpdate": "always"
        }));
        json["telemetryPacketSets"][0]["members"][0]["members"].as_array_mut().unwrap().insert(1, json!("T.c.Mode"));
    });
    let gds = FakeGds::start(&[&groundkit_channels::ChannelsPlugin], dictionary).await.unwrap();
    // Label "hi", Mode never written, Count 9, Temp 1.25.
    let label = [0, 2, b'h', b'i', 0, 0, 0, 0, 0, 0];
    let values = [&label[..], &[0], &[0, 0, 0, 9], &1.25f32.to_be_bytes()].concat();
    gds.receive(&[&[0, 4, 0, 1][..], &TIME, &values].concat()).await;

    let samples = gds.records(&["fprime.channel"]).await;
    let got: Vec<_> = samples.iter().map(|r| (r.id.unwrap(), r.body["value"].clone())).collect();
    assert_eq!(got, [(770, json!("hi")), (768, json!(9)), (769, json!(1.25))]);
    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].body["reason"], "channel T.c.Mode: 0 is not a constant of enum T.Mode");
    assert_eq!((errors[0].raw.as_ref(), &errors[0].body["partial"]), (&[0][..], &json!(true)));
}

#[tokio::test]
async fn a_packet_of_another_packet_set_is_an_error_not_wrong_values() {
    let dictionary = dictionary_with(|json| {
        let packet = |members| json!({"name": "P", "id": 1, "group": 1, "members": members});
        json["telemetryPacketSets"] = json!([
            {"name": "Ground", "members": [packet(json!(["T.c.Count"]))], "omitted": []},
            {"name": "Flight", "members": [packet(json!(["T.c.Temp", "T.c.Count"]))], "omitted": []},
        ]);
    });
    let gds = FakeGds::start(&[&groundkit_channels::ChannelsPlugin], dictionary).await.unwrap();
    let warnings = gds.core.status.snapshot()["warnings"].to_string();
    assert!(warnings.contains("2 telemetry packet sets") && warnings.contains("the first, Ground"), "{warnings}");
    // The flight software uses "Flight": Temp 1.25, Count 9.
    gds.receive(&[&[0, 4, 0, 1][..], &TIME, &1.25f32.to_be_bytes(), &[0, 0, 0, 9]].concat()).await;

    assert_eq!(gds.records(&["fprime.channel"]).await, []);
    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].body["reason"],
        "telemetry packet 1 holds 8 bytes of values, its channels in the dictionary take 4"
    );
    // One packet set: no warning.
    assert_eq!(self::gds().await.core.status.snapshot()["warnings"], json!([]));
}

#[tokio::test]
async fn an_identifier_above_32_bits_is_not_the_channel_or_packet_of_its_low_bits() {
    let dictionary = dictionary_with(|json| {
        let ty = json!({"name": "U64", "kind": "integer", "size": 64, "signed": false});
        for name in ["FwChanIdType", "FwTlmPacketizeIdType"] {
            let alias = json!({"kind": "alias", "qualifiedName": name, "type": ty, "underlyingType": ty});
            json["typeDefinitions"].as_array_mut().unwrap().push(alias);
        }
    });
    let gds = FakeGds::start(&[&groundkit_channels::ChannelsPlugin], dictionary).await.unwrap();
    // 0x1_0000_0300 is not channel 0x300 (T.c.Count); 0x300 still is.
    gds.receive(&[&[0, 1, 0, 0, 0, 1, 0, 0, 3, 0][..], &TIME, &[0, 0, 0, 9]].concat()).await;
    gds.receive(&[&[0, 1, 0, 0, 0, 0, 0, 0, 3, 0][..], &TIME, &[0, 0, 0, 9]].concat()).await;
    // 0x1_0000_0001 is not telemetry packet 1.
    let label = [0, 2, b'h', b'i', 0, 0, 0, 0, 0, 0];
    let values = [&label[..], &[0, 0, 0, 9], &1.25f32.to_be_bytes()].concat();
    gds.receive(&[&[0, 4, 0, 0, 0, 1, 0, 0, 0, 1][..], &TIME, &values].concat()).await;

    let samples = gds.records(&["fprime.channel"]).await;
    assert_eq!(samples.iter().map(|r| r.id).collect::<Vec<_>>(), [Some(768)]);
    let errors = gds.records(&["gds.decode_error"]).await;
    let reasons: Vec<_> = errors.iter().map(|r| r.body["reason"].as_str().unwrap()).collect();
    assert_eq!(
        reasons,
        ["channel 4294968064 is not in the dictionary", "telemetry packet 4294967297 is not in the dictionary"]
    );
}
