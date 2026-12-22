//! PRM-1: `fixtures/vectors/params.json`, the results of `fprime-prm-write` and
//! `fprime-prm-decode`; and no panic on damaged files (MNT-6).

use groundkit_core::serde_json::{self, Value};
use groundkit_params::{to_csv, to_json, to_seq, to_text, ParamDictionary};
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The result of one vector, in the shape of its expectation.
fn run(vector: &Value) -> Result<Value, String> {
    let dict = ParamDictionary::load(&fixtures().join(vector["dictionary"].as_str().unwrap()))?;
    let input = vector["input_file"].as_str().map(|file| std::fs::read(fixtures().join(file)).unwrap());
    match vector["operation"].as_str().unwrap() {
        "decode_dat" => {
            let bytes = hex(vector["input"].as_str().unwrap());
            if let Some(file) = input {
                assert_eq!(file, bytes);
            }
            let values = dict.from_dat(&bytes)?;
            let json = to_json(&values);
            // The values are compared; the text and CSV of the fixture name types as the Python GDS does.
            let _ = (to_text(&values), to_csv(&values));
            Ok(json)
        }
        operation => {
            let file = serde_json::from_slice(&input.unwrap()).unwrap();
            let values = dict.select(&file, false)?;
            match operation {
                "encode_dat" => Ok(to_hex(&dict.to_dat(&values)?).into()),
                "encode_seq" => Ok(to_seq(&values, false)?.into()),
                other => panic!("unknown operation {other}"),
            }
        }
    }
}

#[test]
fn vectors() {
    let file: Value = serde_json::from_slice(&std::fs::read(fixtures().join("vectors/params.json")).unwrap()).unwrap();
    let vectors = file["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 10);
    for vector in vectors {
        let source = &vector["source"];
        match (run(vector), vector["expected_error"]["message"].as_str()) {
            (Err(message), Some(expected)) => assert_eq!(message, expected, "{source}"),
            (Ok(result), None) => {
                let expected = vector.get("expected").or(vector.get("expected_text")).unwrap();
                assert_eq!(&result, expected.get("json").unwrap_or(expected), "{source}");
                if let Some(file) = vector["expected_file"].as_str() {
                    assert_eq!(result, to_hex(&std::fs::read(fixtures().join(file)).unwrap()), "{source}");
                }
            }
            (result, expected) => panic!("{source}: got {result:?}, expected error {expected:?}"),
        }
    }
}

/// A dictionary with a parameter of each kind of type, and a file with a value of each.
fn every_type() -> (ParamDictionary, Value) {
    let dict = serde_json::json!({
        "typeDefinitions": [
            {"kind": "enum", "qualifiedName": "M.Mode", "representationType": {"name": "U8", "kind": "integer", "size": 8, "signed": false},
             "enumeratedConstants": [{"name": "OFF", "value": 0}, {"name": "ON", "value": 3}]},
            {"kind": "array", "qualifiedName": "M.Three", "size": 3, "elementType": {"name": "F32", "kind": "float", "size": 32}},
            {"kind": "array", "qualifiedName": "M.Modes", "size": 2, "elementType": {"name": "M.Mode", "kind": "qualifiedIdentifier"}},
            {"kind": "struct", "qualifiedName": "M.Point", "members": {
                "y": {"type": {"name": "I16", "kind": "integer", "size": 16, "signed": true}, "index": 1},
                "x": {"type": {"name": "U64", "kind": "integer", "size": 64, "signed": false}, "index": 0},
                "label": {"type": {"name": "string", "kind": "string", "size": 8}, "index": 2},
                "modes": {"type": {"name": "M.Modes", "kind": "qualifiedIdentifier"}, "index": 3},
                "raw": {"type": {"name": "U8", "kind": "integer", "size": 8, "signed": false}, "index": 4, "size": 2}}}
        ],
        "parameters": [
            {"name": "a.b.I", "id": 1, "type": {"name": "I32", "kind": "integer", "size": 32, "signed": true}, "default": -7},
            {"name": "a.b.F", "id": 2, "type": {"name": "F64", "kind": "float", "size": 64}},
            {"name": "a.b.B", "id": 3, "type": {"name": "bool", "kind": "bool"}},
            {"name": "c.E", "id": 4, "type": {"name": "M.Mode", "kind": "qualifiedIdentifier"}},
            {"name": "c.A", "id": 5, "type": {"name": "M.Three", "kind": "qualifiedIdentifier"}},
            {"name": "c.S", "id": 6, "type": {"name": "M.Point", "kind": "qualifiedIdentifier"}},
            {"name": "c.T", "id": 7, "type": {"name": "string", "kind": "string", "size": 16}}
        ]
    });
    let values = serde_json::json!({
        "a.b": {"F": 2.5, "B": true},
        "c": {"E": "ON", "A": [1, 0.5, -2], "T": "a \"b\", c",
              "S": {"x": 18446744073709551615u64, "y": -2, "label": "é", "modes": ["OFF", "ON"], "raw": [1, 255]}}
    });
    (ParamDictionary::from_json("test", dict).unwrap(), values)
}

#[test]
fn every_type_round_trips() {
    let (dict, file) = every_type();
    let values = dict.select(&file, true).unwrap();
    assert_eq!(values.len(), 7, "the default of a.b.I is included");
    let dat = dict.to_dat(&values).unwrap();
    let decoded = dict.from_dat(&dat).unwrap();
    let json = to_json(&decoded);
    let mut expected = file.clone();
    expected["a.b"] = serde_json::json!({"I": -7, "F": 2.5, "B": true});
    expected["c"]["A"] = serde_json::json!([1.0, 0.5, -2.0]);
    assert_eq!(json, expected);
    // Encoding the decoded JSON gives the same file.
    assert_eq!(dict.to_dat(&dict.select(&json, false).unwrap()).unwrap(), dat);
    assert!(to_text(&decoded)
        .contains("\n\nComponent: c\n  A = [1.0,0.5,-2.0] (type: M.Three, id: 5)\n  E = \"ON\" (type: M.Mode, id: 4)"));
    assert!(to_csv(&decoded).contains("c,T,\"a \"\"b\"\", c\",string,7"));
    assert_eq!(
        to_seq(&values[..2], true).unwrap(),
        "; Autocoded sequence file from JSON\nR00:00:00 a.b.B_PRM_SET true\nR00:00:00 a.b.B_PRM_SAVE\nR00:00:00 a.b.F_PRM_SET 2.5\nR00:00:00 a.b.F_PRM_SAVE"
    );
    // The quotes inside a struct are doubled: the file is valid CSV.
    assert!(to_csv(&decoded).contains("c,S,\"{\"\"x\"\":18446744073709551615,"), "{}", to_csv(&decoded));
}

#[test]
fn seqgen_takes_the_sequence_of_an_array_and_of_a_structure() {
    let u8_type = serde_json::json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
    let named = |name: &str| serde_json::json!({"name": name, "kind": "qualifiedIdentifier"});
    let command = |name: &str, opcode: u32, ty: &Value| serde_json::json!({"name": name, "commandKind": "set", "opcode": opcode, "formalParams": [{"name": "val", "type": ty}]});
    let json = serde_json::json!({
        "metadata": {},
        "typeDefinitions": [
            {"kind": "enum", "qualifiedName": "M.Mode", "representationType": u8_type,
             "enumeratedConstants": [{"name": "OFF", "value": 0}, {"name": "ON", "value": 3}]},
            {"kind": "array", "qualifiedName": "M.Modes", "size": 2, "elementType": named("M.Mode")},
            {"kind": "struct", "qualifiedName": "M.Point", "members": {
                "x": {"type": u8_type, "index": 0},
                "label": {"type": {"name": "string", "kind": "string", "size": 8}, "index": 1},
                "modes": {"type": named("M.Modes"), "index": 2}}},
            {"kind": "array", "qualifiedName": "M.Points", "size": 2, "elementType": named("M.Point")}
        ],
        "commands": [
            command("c.MODES_PRM_SET", 1, &named("M.Modes")),
            command("c.POINT_PRM_SET", 2, &named("M.Point")),
            command("c.POINTS_PRM_SET", 3, &named("M.Points"))
        ],
        "events": [], "telemetryChannels": [], "telemetryPacketSets": [],
        "parameters": [
            {"name": "c.modes", "id": 1, "type": named("M.Modes")},
            {"name": "c.point", "id": 2, "type": named("M.Point")},
            {"name": "c.points", "id": 3, "type": named("M.Points")}
        ]
    });
    let commands = groundkit_core::Dictionary::parse("test", &json.to_string()).unwrap();
    let dict = ParamDictionary::from_json("test", json).unwrap();
    let point = serde_json::json!({"x": 7, "label": "it's \"a\"", "modes": ["ON", "OFF"]});
    let file = serde_json::json!({"c": {"modes": ["OFF", "ON"], "point": point, "points": [point, point]}});
    let values = dict.select(&file, false).unwrap();
    let text = to_seq(&values, false).unwrap();
    assert_eq!(
        text.lines().nth(2).unwrap(),
        r#"R00:00:00 c.POINT_PRM_SET '{"x": 7, "label": "it\u0027s \"a\"", "modes": ["ON", "OFF"]}'"#
    );
    let binary = groundkit_sequences::check(&text, &commands, 2, false).unwrap();
    // Each record holds the command as it is sent with the value of the file.
    for (name, value) in [
        ("c.MODES_PRM_SET", &file["c"]["modes"]),
        ("c.POINT_PRM_SET", &point),
        ("c.POINTS_PRM_SET", &file["c"]["points"]),
    ] {
        let packet = commands.encode_command(name, &serde_json::json!([value])).unwrap().bytes;
        assert!(binary.windows(packet.len()).any(|w| w == packet), "{name}");
    }
}

/// A dictionary with the string parameter `c.T` and the command that sets it.
fn with_a_string() -> Value {
    let string = serde_json::json!({"name": "string", "kind": "string", "size": 40});
    serde_json::json!({
        "metadata": {}, "typeDefinitions": [],
        "commands": [{"name": "c.T_PRM_SET", "commandKind": "set", "opcode": 1, "formalParams": [{"name": "val", "type": string}]}],
        "events": [], "telemetryChannels": [], "telemetryPacketSets": [],
        "parameters": [{"name": "c.T", "id": 1, "type": string}]
    })
}

#[test]
fn a_sequence_sets_the_text_the_parameter_file_holds() {
    let commands = groundkit_core::Dictionary::parse("test", &with_a_string().to_string()).unwrap();
    let dict = ParamDictionary::from_json("test", with_a_string()).unwrap();
    let sequence = |text: &str| {
        let file = serde_json::json!({"c": {"T": text}});
        let values = dict.select(&file, false).unwrap();
        dict.to_dat(&values).unwrap();
        to_seq(&values, false)
    };
    for text in [
        "",
        "plain",
        "a\"b",
        "it's",
        "a\\b",
        "\u{e9}t\u{e9}",
        "/s\u{e9}q/\"a\"\\b",
        "a\\\\",
        "a\\\"b's",
        "\\'a\"",
        "; x",
        "[1, 2]",
        "a\tb",
    ] {
        let written = sequence(text).unwrap();
        let binary = groundkit_sequences::check(&written, &commands, 2, false).expect(&written);
        let packet = commands.encode_command("c.T_PRM_SET", &serde_json::json!([text])).unwrap().bytes;
        assert!(binary.windows(packet.len()).any(|w| w == packet), "{written}");
    }
    assert_eq!(sequence("a\"b").unwrap().lines().nth(1).unwrap(), "R00:00:00 c.T_PRM_SET 'a\"b'");
    // What no quoted text of a sequence gives is refused, not written as another text.
    for text in ["a\nb", "a\rb", "it's \"a\"", "dir\\", "'\\\\\""] {
        let message = sequence(text).unwrap_err();
        assert!(message.starts_with("c.T: a sequence cannot hold this text"), "{text:?}: {message}");
    }
}

/// `fpp-to-dict` writes a default constant with the name of its enum; a value of the file is the constant alone.
#[test]
fn the_default_of_an_enum_parameter_is_written() {
    let named = |name: &str| serde_json::json!({"name": name, "kind": "qualifiedIdentifier"});
    let u8_type = serde_json::json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
    let dict = serde_json::json!({
        "typeDefinitions": [
            {"kind": "enum", "qualifiedName": "M.Mode", "representationType": u8_type, "default": "M.Mode.OFF",
             "enumeratedConstants": [{"name": "OFF", "value": 0}, {"name": "ON", "value": 3}]},
            {"kind": "array", "qualifiedName": "M.Modes", "size": 2, "elementType": named("M.Mode")},
            {"kind": "struct", "qualifiedName": "M.P", "members": {
                "m": {"type": named("M.Mode"), "index": 0},
                "two": {"type": named("M.Mode"), "index": 1, "size": 2},
                "n": {"type": u8_type, "index": 2}}}
        ],
        "parameters": [
            {"name": "M.c.MODE", "id": 1, "type": named("M.Mode"), "default": "M.Mode.ON"},
            {"name": "M.c.MODES", "id": 2, "type": named("M.Modes"), "default": ["M.Mode.ON", "M.Mode.OFF"]},
            {"name": "M.c.PP", "id": 3, "type": named("M.P"),
             "default": {"m": "M.Mode.ON", "two": ["M.Mode.OFF", "M.Mode.ON"], "n": 4}}
        ]
    });
    let dict = ParamDictionary::from_json("test", dict).unwrap();
    let defaults = dict.select(&serde_json::json!({}), true).unwrap();
    let dat = dict.to_dat(&defaults).unwrap();
    assert_eq!(
        to_hex(&dat[4..]),
        "a5000000050000000103a500000006000000020300a50000000800000003030003 04".replace(' ', "")
    );
    let file = serde_json::json!({"M.c": {"MODE": "ON", "MODES": ["ON", "OFF"], "PP": {"m": "ON", "two": ["OFF", "ON"], "n": 4}}});
    assert_eq!(to_json(&dict.from_dat(&dat).unwrap()), file);
}

/// A string cut inside a character decodes to a text with U+FFFD, which is written back as other bytes.
#[test]
fn a_string_that_is_not_utf8_is_named_as_not_written_back() {
    let dict = ParamDictionary::from_json("test", with_a_string()).unwrap();
    let whole = dict.to_dat(&dict.select(&serde_json::json!({"c": {"T": "/s\u{e9}"}}), false).unwrap()).unwrap();
    assert!(dict.not_exact(&whole).unwrap().is_empty());
    let (dict, file) = every_type();
    assert!(dict.not_exact(&dict.to_dat(&dict.select(&file, true).unwrap()).unwrap()).unwrap().is_empty());

    let dict = ParamDictionary::from_json("test", with_a_string()).unwrap();
    let mut cut = hex("a500000009000000010003").into_iter().chain(*b"/s\xc3").collect::<Vec<u8>>();
    cut.splice(0..0, (!groundkit_core::crc32(&cut)).to_be_bytes());
    let decoded = dict.from_dat(&cut).unwrap();
    assert_eq!(to_json(&decoded), serde_json::json!({"c": {"T": "/s\u{fffd}"}}));
    assert_ne!(dict.to_dat(&decoded).unwrap(), cut);
    let names: Vec<String> = dict.not_exact(&cut).unwrap().into_iter().map(|p| p.full_name()).collect();
    assert_eq!(names, ["c.T"]);
}

/// A float that is not finite inside an array: the sequence that `seqgen` compiles sets the value of the
/// `.dat` file.
#[test]
fn seqgen_takes_the_sequence_of_an_array_with_floats_that_are_not_finite() {
    let floats = serde_json::json!({"name": "M.Floats", "kind": "qualifiedIdentifier"});
    let json = serde_json::json!({
        "metadata": {},
        "typeDefinitions": [
            {"kind": "array", "qualifiedName": "M.Floats", "size": 3, "elementType": {"name": "F64", "kind": "float", "size": 64}}
        ],
        "commands": [
            {"name": "c.GAINS_PRM_SET", "commandKind": "set", "opcode": 1, "formalParams": [{"name": "val", "type": floats}]}
        ],
        "events": [], "telemetryChannels": [], "telemetryPacketSets": [],
        "parameters": [{"name": "c.gains", "id": 1, "type": floats}]
    });
    let commands = groundkit_core::Dictionary::parse("test", &json.to_string()).unwrap();
    let dict = ParamDictionary::from_json("test", json).unwrap();
    let file = serde_json::json!({"c": {"gains": ["nan", "inf", "-inf"]}});
    let values = dict.select(&file, false).unwrap();
    let dat = dict.to_dat(&values).unwrap();
    let value = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY].map(|v| v.to_bits().to_be_bytes()).concat();
    assert!(dat.ends_with(&value), "{}", to_hex(&dat));
    let binary = groundkit_sequences::check(&to_seq(&values, false).unwrap(), &commands, 2, false).unwrap();
    assert!(binary.windows(value.len()).any(|w| w == value), "{}", to_hex(&binary));
    // What `prm-decode` prints for the file is taken by `prm-write` too.
    let decoded = to_json(&dict.from_dat(&dat).unwrap());
    assert_eq!(decoded["c"]["gains"], serde_json::json!(["NaN", "Infinity", "-Infinity"]));
    let again = dict.select(&decoded, false).unwrap();
    assert_eq!(dict.to_dat(&again).unwrap(), dat);
    assert_eq!(groundkit_sequences::check(&to_seq(&again, false).unwrap(), &commands, 2, false).unwrap(), binary);
}

#[test]
fn rejected_values_name_the_parameter() {
    let (dict, _) = every_type();
    for (file, message) in [
        (serde_json::json!({"a.b": {"I": 2147483648u32}}), "a.b.I [I32]: 2147483648 is out of range for I32"),
        (serde_json::json!({"a.b": {"B": 1}}), "a.b.B [bool]: 1 is not a boolean"),
        (serde_json::json!({"c": {"E": "ONN"}}), "c.E [M.Mode]: \"ONN\" is not a constant of enum M.Mode"),
        (serde_json::json!({"c": {"A": [1, 2]}}), "c.A [M.Three]: [1,2] is not an array of 3 elements (M.Three)"),
        (serde_json::json!({"c": {"T": "12345678901234567"}}), "c.T [string]: string of 17 bytes exceeds maximum 16"),
        (serde_json::json!({"c": {"X": 1}}), "Unable to find param c.X in dictionary"),
    ] {
        let result = dict.select(&file, false).and_then(|values| dict.to_dat(&values));
        assert_eq!(result.unwrap_err(), message);
    }
}

/// Every prefix of a valid file, and every single-byte change with the checksum made right
/// again, decodes or fails with a message; nothing panics.
#[test]
fn damaged_files_never_panic() {
    let (dict, file) = every_type();
    let dat = dict.to_dat(&dict.select(&file, true).unwrap()).unwrap();
    let with_checksum = |data: &[u8]| {
        let mut out = (!groundkit_core::crc32(data)).to_be_bytes().to_vec();
        out.extend_from_slice(data);
        out
    };
    let mut errors = 0;
    for end in 0..dat.len() {
        errors += usize::from(dict.from_dat(&dat[..end]).is_err());
        if end >= 4 {
            errors += usize::from(dict.from_dat(&with_checksum(&dat[4..end])).is_err());
        }
    }
    for index in 4..dat.len() {
        for change in [0x01, 0x80, 0xFF] {
            let mut data = dat[4..].to_vec();
            data[index - 4] ^= change;
            if let Err(message) = dict.from_dat(&with_checksum(&data)) {
                assert!(!message.is_empty());
                errors += 1;
            }
        }
    }
    assert!(errors > dat.len(), "{errors} errors");
    assert_eq!(
        dict.from_dat(&with_checksum(&[0xA5, 0, 0, 0, 3, 0, 0, 0, 1])).unwrap_err(),
        "Record of a.b.I at offset 5: size 3 is less than the identifier"
    );
}

#[test]
fn a_dictionary_that_is_no_object_is_refused() {
    for text in ["1", "\"x\"", "[]", "[{}]", "true"] {
        let error = ParamDictionary::from_json("d.json", serde_json::from_str(text).unwrap()).err();
        assert!(error.as_ref().is_some_and(|e| e.contains("d.json: top level is not an object")), "{text}: {error:?}");
    }
}

/// A dictionary whose `FwPrmIdType` has `bits` bits, with one U16 parameter `a.P` of identifier `id`.
fn with_id_type(bits: u8, id: u64) -> Result<ParamDictionary, String> {
    let ty = serde_json::json!({"name": format!("U{bits}"), "kind": "integer", "size": bits, "signed": false});
    let dict = serde_json::json!({
        "typeDefinitions": [{"kind": "alias", "qualifiedName": "FwPrmIdType", "type": ty, "underlyingType": ty}],
        "parameters": [{"name": "a.P", "id": id, "type": {"name": "U16", "kind": "integer", "size": 16, "signed": false}}]
    });
    ParamDictionary::from_json("test", dict)
}

#[test]
fn the_identifier_has_the_size_of_the_parameter_id_type_of_the_dictionary() {
    // What `Svc::PrmDb` reads: delimiter, record size (identifier and value), identifier, value.
    for (bits, id, record) in [
        (8, 0x12, "a5000000031212ab"),
        (16, 0x100, "a500000004010012ab"),
        (32, 0x100, "a5000000060000010012ab"),
        (64, 0x0102_0304_0506_0708, "a50000000a010203040506070812ab"),
    ] {
        let dict = with_id_type(bits, id).unwrap();
        let values = dict.select(&serde_json::json!({"a": {"P": 0x12ab}}), false).unwrap();
        let dat = dict.to_dat(&values).unwrap();
        assert_eq!(to_hex(&dat[4..]), record, "{bits} bits");
        let decoded = dict.from_dat(&dat).unwrap();
        assert_eq!(to_json(&decoded), serde_json::json!({"a": {"P": 0x12ab}}), "{bits} bits");
        assert_eq!(decoded[0].0.id, id, "{bits} bits");
        // A file cut before the identifier, with its checksum.
        let mut cut = hex(&record[..10]);
        let crc = !groundkit_core::crc32(&cut);
        cut.splice(0..0, crc.to_be_bytes());
        let size = bits / 8;
        assert_eq!(
            dict.from_dat(&cut).unwrap_err(),
            format!("Incomplete parameter ID at offset 9: expected {size} bytes, got 0"),
            "{bits} bits"
        );
    }
    // A dictionary without the type has the identifier of 32 bits.
    let none =
        ParamDictionary::from_json("test", serde_json::json!({"typeDefinitions": [], "parameters": []})).unwrap();
    assert_eq!(none.to_dat(&[]).unwrap(), hex("ffffffff"));
}

#[test]
fn an_identifier_that_does_not_fit_the_parameter_id_type_is_refused() {
    assert_eq!(
        with_id_type(8, 0x100).err().unwrap(),
        "test: parameters[0]: \"id\" 256 does not fit FwPrmIdType (8 bits)"
    );
    assert_eq!(
        with_id_type(16, 0x1_0000).err().unwrap(),
        "test: parameters[0]: \"id\" 65536 does not fit FwPrmIdType (16 bits)"
    );
    assert_eq!(
        with_id_type(32, 1 << 32).err().unwrap(),
        "test: parameters[0]: \"id\" 4294967296 does not fit FwPrmIdType (32 bits)"
    );
    assert!(with_id_type(64, u64::MAX).is_ok());
}

/// The start of a `.dat` file is that of the `Svc::PrmDb` of the F Prime version of the dictionary: no
/// checksum before v4.2, one in the byte order of the processor at v4.2, a big-endian one from v4.3. The
/// bytes are the `PrmDb.dat` that led-blinker saved with `BLINK_INTERVAL` 7 at v3.6.0, v4.2.0 and v4.3.0
/// (identifier 0xe00 at v3.6.0, 0x10005000 after).
#[test]
fn a_file_starts_as_the_f_prime_version_of_the_dictionary_reads_it() {
    let file = serde_json::json!({"LedBlinker.led": {"BLINK_INTERVAL": 7}});
    let of_version = |version: Option<&str>, id: u32| {
        let mut dict = serde_json::json!({
            "metadata": {},
            "typeDefinitions": [],
            "parameters": [{
                "name": "LedBlinker.led.BLINK_INTERVAL", "id": id,
                "type": {"name": "U32", "kind": "integer", "size": 32, "signed": false}
            }]
        });
        if let Some(version) = version {
            dict["metadata"]["frameworkVersion"] = version.into();
        }
        ParamDictionary::from_json("test", dict).unwrap()
    };
    let write = |dict: &ParamDictionary| to_hex(&dict.to_dat(&dict.select(&file, false).unwrap()).unwrap());

    let saved = "a50000000800000e0000000007";
    for version in ["v3.5.1", "v3.6.0", "v4.0.0", "4.1.1", "v4.0.1a1-59-g0d78cd407ce", "v4.1.1-46-g5e1a22edce8"] {
        let dict = of_version(Some(version), 0xe00);
        assert_eq!(write(&dict), saved, "{version}");
        assert_eq!(to_json(&dict.from_dat(&hex(saved)).unwrap()), file, "{version}");
        assert_eq!(
            dict.from_dat(&hex(&saved[..8])).unwrap_err(),
            "Incomplete record size at offset 1: expected 4 bytes, got 3",
            "{version}"
        );
    }

    let records = "a5000000081000500000000007";
    let (little, big) = (format!("eb6a39ab{records}"), format!("ab396aeb{records}"));
    // The commit that added the checksum, the one before the big-endian one, a release branch of v4.2.
    let native =
        ["v4.2.0", "v4.2.0a1", "4.2.3", "v4.1.1-47-ge9dfd3ae893", "v4.2.0-6-g425418e239a", "v4.2.2-3-g0123456"];
    for version in native {
        let dict = of_version(Some(version), 0x1000_5000);
        assert_eq!(write(&dict), little, "{version}");
        for saved in [&little, &big] {
            assert_eq!(to_json(&dict.from_dat(&hex(saved)).unwrap()), file, "{version}");
        }
        assert_eq!(
            dict.from_dat(&hex(&format!("eb6a39ac{records}"))).unwrap_err(),
            "CRC mismatch: file header has 0xeb6a39ac, computed 0xab396aeb",
            "{version}"
        );
    }

    // From the commit that made it big-endian, as a development build between v4.2.0 and v4.3.0 names itself.
    let big_endian = [
        Some("v4.2.0-7-gdde9980ccc9"),
        Some("v4.2.0-719-g921de8e2bc"),
        Some("v4.3.0a1"),
        Some("v4.3.0"),
        Some("v4.4.2"),
        Some("v5.0.0"),
        Some("devel"),
        Some("v4"),
        None,
    ];
    for version in big_endian {
        let dict = of_version(version, 0x1000_5000);
        assert_eq!(write(&dict), big, "{version:?}");
        assert_eq!(to_json(&dict.from_dat(&hex(&big)).unwrap()), file, "{version:?}");
        for refused in [little.as_str(), records] {
            assert!(dict.from_dat(&hex(refused)).unwrap_err().starts_with("CRC mismatch"), "{version:?}");
        }
    }
}
