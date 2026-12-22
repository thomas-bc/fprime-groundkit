use groundkit_core::serde_json::json;
use groundkit_core::testing::FakeGds;
use groundkit_core::{Dictionary, FlightTime};

const DICTIONARY: &str = include_str!("../../../tests/data/dictionary.json");
/// Time tag: base 2, context 0, 100 s, 7 µs.
const TIME: [u8; 11] = [0, 2, 0, 0, 0, 0, 100, 0, 0, 0, 7];

fn event(id: u16, args: &[u8]) -> Vec<u8> {
    let mut packet = vec![0, 2, 0, 0];
    packet.extend(id.to_be_bytes());
    packet.extend(TIME);
    packet.extend(args);
    packet
}

#[tokio::test]
async fn events_are_decoded_with_their_arguments_and_text() {
    let dictionary = Dictionary::parse("dictionary.json", DICTIONARY).unwrap();
    let gds = FakeGds::start(&[&groundkit_events::EventsPlugin], dictionary).await.unwrap();
    gds.receive(&event(512, &[])).await;
    gds.receive(&event(513, &[1, 0x01, 0xFF])).await;
    gds.receive(&event(999, &[])).await; // not in the dictionary
    gds.receive(&event(513, &[1])).await; // too short
    gds.receive(&event(512, &[0])).await; // too long

    let events = gds.records(&["fprime.event"]).await;
    // The last packet holds a whole event before the byte that is not one: it is kept.
    assert_eq!(events.len(), 3);
    assert_eq!(events[2].id, Some(512));
    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors[2].raw.as_ref(), &[0]);
    assert_eq!(errors[2].body["partial"], true);
    assert_eq!(events[0].id, Some(512));
    assert_eq!(events[0].flight_time, Some(FlightTime { base: 2, context: 0, seconds: 100, microseconds: 7 }));
    // The event without the packet type: identifier, time tag, arguments.
    assert_eq!(events[0].raw.as_ref(), &event(512, &[])[2..]);
    assert_eq!(
        events[0].body,
        json!({"name": "T.c.NoOp", "severity": "ACTIVITY_HI", "args": {}, "display_text": "Received a NO-OP command"})
    );
    assert_eq!(
        events[1].body,
        json!({"name": "T.c.ModeSet", "severity": "WARNING_LO", "args": {"mode": "ON", "level": 511},
               "display_text": "Mode ON at level 0x1ff"})
    );

    let errors = gds.records(&["gds.decode_error"]).await;
    let reasons: Vec<_> = errors.iter().map(|r| r.body["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons.len(), 3);
    assert_eq!(reasons[0], "event 999 is not in the dictionary");
    assert!(reasons[1].starts_with("event T.c.ModeSet argument level:"), "{}", reasons[1]);
    assert_eq!(reasons[2], "needed 4 bytes at offset 17, 1 left");
}

#[tokio::test]
async fn several_events_in_one_packet_are_each_a_record() {
    let dictionary = Dictionary::parse("dictionary.json", DICTIONARY).unwrap();
    let gds = FakeGds::start(&[&groundkit_events::EventsPlugin], dictionary).await.unwrap();
    let mut packet = event(512, &[]);
    packet.extend(&event(513, &[1, 0x01, 0xFF])[2..]);
    gds.receive(&packet).await;

    let events = gds.records(&["fprime.event"]).await;
    let ids: Vec<_> = events.iter().map(|r| r.id).collect();
    assert_eq!(ids, [Some(512), Some(513)]);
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
    let gds = FakeGds::start(&[&groundkit_events::EventsPlugin], wide_time()).await.unwrap();
    gds.receive(&[&[0, 2, 0, 0, 2, 0][..], &WIDE_TIME].concat()).await;
    let events = gds.records(&["fprime.event"]).await;
    assert_eq!(events.len(), 1);
    let time = events[0].flight_time.unwrap();
    assert_eq!(
        (u64::from(time.base), u64::from(time.context), time.seconds, time.microseconds),
        (65538, 258, 1000, 500)
    );
    // As the API gives it, and as the command-line tools print it.
    let record = events[0].to_json();
    assert_eq!(record["flight_time"], json!({"base": 65538, "context": 258, "seconds": 1000, "microseconds": 500}));
    let (readable, raw) = groundkit_core::flight_time_text(&record["flight_time"]);
    assert_eq!((readable.as_str(), raw.as_str()), ("TB_65538: 1000.000500s, context=258", "(65538(258)-1000:500)"));
}

#[tokio::test]
async fn an_identifier_above_32_bits_is_not_the_event_of_its_low_bits() {
    let mut json: groundkit_core::serde_json::Value = groundkit_core::serde_json::from_str(DICTIONARY).unwrap();
    let ty = json!({"name": "U64", "kind": "integer", "size": 64, "signed": false});
    let alias = json!({"kind": "alias", "qualifiedName": "FwEventIdType", "type": ty, "underlyingType": ty});
    json["typeDefinitions"].as_array_mut().unwrap().push(alias);
    let dictionary = Dictionary::parse("wide.json", &json.to_string()).unwrap();
    let gds = FakeGds::start(&[&groundkit_events::EventsPlugin], dictionary).await.unwrap();
    // 0x1_0000_0200 is not event 0x200 (T.c.NoOp); 0x200 still is.
    gds.receive(&[&[0, 2, 0, 0, 0, 1, 0, 0, 2, 0][..], &TIME].concat()).await;
    gds.receive(&[&[0, 2, 0, 0, 0, 0, 0, 0, 2, 0][..], &TIME].concat()).await;

    let events = gds.records(&["fprime.event"]).await;
    assert_eq!(events.iter().map(|r| r.id).collect::<Vec<_>>(), [Some(512)]);
    let errors = gds.records(&["gds.decode_error"]).await;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].body["reason"], "event 4294967808 is not in the dictionary");
}

/// A time tag may hold a second or more in its microseconds: they are carried into the seconds of the
/// readable time, as the Python client does; the raw time keeps the two fields.
#[test]
fn microseconds_of_a_second_or_more_are_carried_into_the_seconds() {
    let time = |base: u64, microseconds: u64| json!({"base": base, "context": 0, "seconds": 100, "microseconds": microseconds});
    let text = |base, microseconds| groundkit_core::flight_time_text(&time(base, microseconds));
    assert_eq!(text(2, 999_999), ("1970-01-01T00:01:40.999999".to_string(), "(2(0)-100:999999)".to_string()));
    assert_eq!(text(2, 1_000_000), ("1970-01-01T00:01:41.000000".to_string(), "(2(0)-100:1000000)".to_string()));
    assert_eq!(text(2, 4_294_967_295).0, "1970-01-01T01:13:14.967295");
    assert_eq!(text(3, 2_500_000).0, "TB_SC_TIME: 102.500000s, context=0");
}
