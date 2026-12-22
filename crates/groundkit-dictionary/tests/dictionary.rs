use groundkit_dictionary::{Dictionary, Member, Reader, Type};
use serde_json::{json, Value};

const DICT: &str = include_str!("data/small.json");

fn dict() -> Dictionary {
    Dictionary::parse("small.json", DICT).unwrap()
}

fn round_trip(d: &Dictionary, ty: &Type, value: Value, bytes: &[u8]) {
    let mut out = Vec::new();
    d.encode(ty, &value, &mut out).unwrap();
    assert_eq!(out, bytes, "encoding of {value}");
    let mut r = Reader::new(bytes);
    assert_eq!(d.decode(ty, &mut r).unwrap(), value);
    assert_eq!(r.remaining(), 0);
}

#[test]
fn loads_definitions() {
    let d = dict();
    assert_eq!(d.version(), "v1");
    let cmd = d.command("T.c.SET").unwrap();
    assert_eq!(cmd.opcode, 0x10);
    assert_eq!(cmd.params.len(), 2);
    assert_eq!(d.command_by_opcode(0x10).unwrap().name, "T.c.SET");
    assert_eq!(d.event(2).unwrap().severity, "ACTIVITY_HI");
    assert_eq!(d.channel(3).unwrap().format.as_deref(), Some("{.2f} V"));
    // An alias resolves to its underlying type.
    assert_eq!(d.types["FwOpcodeType"], Type::U32);
}

#[test]
fn definitions_keep_their_annotation_and_the_name_of_their_type() {
    let mut json: Value = serde_json::from_str(DICT).unwrap();
    json["commands"][0]["annotation"] = json!("Sets the colour");
    json["commands"][0]["formalParams"][1]["annotation"] = json!("How bright");
    json["commands"][0]["formalParams"][1]["type"] = json!({"name": "FwOpcodeType", "kind": "qualifiedIdentifier"});
    json["events"][0]["annotation"] = json!("A no-op");
    json["telemetryChannels"][0]["annotation"] = json!("The bus");
    let d = Dictionary::parse("small.json", &json.to_string()).unwrap();
    let set = d.command("T.c.SET").unwrap();
    assert_eq!((set.description.as_str(), set.params[0].description.as_str()), ("Sets the colour", ""));
    let level = &set.params[1];
    assert_eq!(
        (level.description.as_str(), level.declared.as_str(), &level.ty),
        ("How bright", "FwOpcodeType", &Type::U32)
    );
    assert_eq!(d.event(1).unwrap().description, "A no-op");
    assert_eq!(
        (d.channel(3).unwrap().description.as_str(), d.channel(3).unwrap().declared.as_str()),
        ("The bus", "F32")
    );
    assert_eq!(d.channel(4).unwrap().description, "");
}

#[test]
fn scalar_round_trips() {
    let d = dict();
    let int = |bits, signed| Type::Int { bits, signed };
    round_trip(&d, &int(8, false), json!(255), &[0xFF]);
    round_trip(&d, &int(8, true), json!(-1), &[0xFF]);
    round_trip(&d, &int(16, true), json!(-2), &[0xFF, 0xFE]);
    round_trip(&d, &int(32, false), json!(0xDEADBEEFu32), &[0xDE, 0xAD, 0xBE, 0xEF]);
    // 64-bit integers are decimal strings (API-4).
    round_trip(&d, &int(64, false), json!("18446744073709551615"), &[0xFF; 8]);
    round_trip(&d, &int(64, true), json!("-1"), &[0xFF; 8]);
    round_trip(&d, &Type::Float { bits: 32 }, json!(1.5), &[0x3F, 0xC0, 0, 0]);
    round_trip(&d, &Type::Float { bits: 64 }, json!(-2.0), &[0xC0, 0, 0, 0, 0, 0, 0, 0]);
    round_trip(&d, &Type::Float { bits: 32 }, json!("Infinity"), &[0x7F, 0x80, 0, 0]);
    round_trip(&d, &Type::Bool, json!(true), &[0xFF]);
    round_trip(&d, &Type::Bool, json!(false), &[0x00]);
    round_trip(&d, &Type::String { max: 8 }, json!("hé"), &[0, 3, b'h', 0xC3, 0xA9]);
}

#[test]
fn composite_round_trips() {
    let d = dict();
    round_trip(&d, &d.types["T.Color"], json!("GREEN"), &[1]);
    round_trip(&d, &d.types["T.Pair"], json!([1, 2]), &[0, 1, 0, 2]);
    // Members are encoded by "index": `b` (index 0) before `a` (index 1).
    round_trip(&d, &d.types["T.Mixed"], json!({"a": "RED", "b": [7, 8], "c": [1, 2, 3]}), &[0, 7, 0, 8, 0, 1, 2, 3]);
}

#[test]
fn numbers_may_be_given_as_text() {
    let d = dict();
    let mut out = Vec::new();
    d.encode(&Type::U16, &json!("0x1F"), &mut out).unwrap();
    d.encode(&Type::Bool, &json!("True"), &mut out).unwrap();
    d.encode(&Type::Float { bits: 32 }, &json!("1.5"), &mut out).unwrap();
    assert_eq!(out, [0, 0x1F, 0xFF, 0x3F, 0xC0, 0, 0]);
}

#[test]
fn invalid_values_are_rejected() {
    let d = dict();
    let reject = |ty: &Type, value: Value, part: &str| {
        let e = d.encode(ty, &value, &mut Vec::new()).unwrap_err();
        assert!(e.0.contains(part), "{e} should contain {part}");
    };
    reject(&Type::U8, json!(256), "out of range");
    reject(&Type::U8, json!(-1), "out of range");
    reject(&Type::U8, json!(1.5), "not an integer");
    // A JSON number beyond 64 bits is an integer that no type holds.
    for ty in [Type::U8, Type::Int { bits: 64, signed: true }, Type::Int { bits: 64, signed: false }] {
        reject(&ty, json!(18446744073709551616.0), "is out of range for ");
        reject(&ty, json!(-9223372036854777856.0), "is out of range for ");
    }
    reject(&Type::Bool, json!(1), "not a boolean");
    // A JSON Boolean is not a number: `true` is not sent as 1.
    reject(&Type::U8, json!(true), "true is not an integer (U8)");
    reject(&Type::Int { bits: 32, signed: true }, json!(false), "false is not an integer (I32)");
    reject(&Type::Float { bits: 32 }, json!(true), "true is not a number (F32)");
    reject(&Type::Float { bits: 64 }, json!(false), "false is not a number (F64)");
    reject(&d.types["T.Pair"], json!([1, true]), "true is not an integer");
    reject(&Type::String { max: 2 }, json!("abc"), "exceeds maximum");
    reject(&d.types["T.Color"], json!("PINK"), "not a constant");
    reject(&d.types["T.Pair"], json!([1]), "array of 2");
    reject(&d.types["T.Mixed"], json!({"a": "RED", "b": [1, 2]}), "member c is missing");
    reject(&d.types["T.Mixed"], json!({"a": "RED", "b": [1, 2], "c": [1, 2, 3], "z": 1}), "no member z");
}

#[test]
fn invalid_bytes_are_rejected() {
    let d = dict();
    let reject = |ty: &Type, bytes: &[u8], part: &str| {
        let e = d.decode(ty, &mut Reader::new(bytes)).unwrap_err();
        assert!(e.0.contains(part), "{e} should contain {part}");
    };
    reject(&Type::U32, &[1, 2], "needed 4 bytes");
    reject(&Type::Bool, &[7], "invalid boolean");
    reject(&d.types["T.Color"], &[9], "not a constant");
    reject(&Type::String { max: 2 }, &[0, 3, b'a', b'b', b'c'], "exceeds maximum");
    reject(&Type::String { max: 8 }, &[0, 3, b'a'], "needed 3 bytes");
}

#[test]
fn a_u64_enum_constant_above_the_largest_i64_loads_and_round_trips() {
    let mut json: Value = serde_json::from_str(DICT).unwrap();
    json["typeDefinitions"][3]["representationType"] =
        json!({"name": "U64", "kind": "integer", "size": 64, "signed": false});
    json["typeDefinitions"][3]["enumeratedConstants"][1]["value"] = json!(u64::MAX);
    let d = Dictionary::parse("small.json", &json.to_string()).unwrap();
    round_trip(&d, &d.types["T.Color"], json!("GREEN"), &[0xFF; 8]);
    round_trip(&d, &d.types["T.Color"], json!("RED"), &[0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn a_string_cut_inside_a_character_is_shown_lossy() {
    // Flight software cuts a string at its size: `aé` cut after the first byte of `é`.
    let value = dict().decode(&Type::String { max: 8 }, &mut Reader::new(&[0, 2, b'a', 0xC3])).unwrap();
    assert_eq!(value, json!("a\u{fffd}"));
}

#[test]
fn errors_name_the_file_and_the_first_problem() {
    let e = Dictionary::load(std::path::Path::new("/nonexistent/d.json")).unwrap_err();
    assert!(e.to_string().starts_with("dictionary /nonexistent/d.json: "));

    let e = Dictionary::parse("bad.json", "{ not json").unwrap_err();
    assert_eq!(e.file, "bad.json");

    let e = Dictionary::parse("bad.json", "{}").unwrap_err();
    assert_eq!(e.to_string(), "dictionary bad.json: missing array \"typeDefinitions\"");

    let mut json: Value = serde_json::from_str(DICT).unwrap();
    json["commands"][0]["formalParams"][0]["type"] = json!({"name": "T.Nope", "kind": "qualifiedIdentifier"});
    let e = Dictionary::parse("bad.json", &json.to_string()).unwrap_err();
    assert_eq!(e.problem, "commands[0]: undefined type T.Nope");

    let mut json: Value = serde_json::from_str(DICT).unwrap();
    json["events"][1]["id"] = json!(1);
    let e = Dictionary::parse("bad.json", &json.to_string()).unwrap_err();
    assert_eq!(e.problem, "events[1]: duplicate event id 1");
}

/// What FPP refuses too: the second of two would be sent, recorded or shown as the first.
#[test]
fn a_name_an_identifier_or_an_index_given_twice_in_one_list_is_refused() {
    let problem = |change: &dyn Fn(&mut Value)| {
        let mut json: Value = serde_json::from_str(DICT).unwrap();
        change(&mut json);
        Dictionary::parse("bad.json", &json.to_string()).map(|_| ()).unwrap_err().problem
    };
    let twice = |section: &'static str, key: &'static str| {
        problem(&|json| {
            let first = json[section][0][key].clone();
            json[section][1][key] = first;
        })
    };
    assert_eq!(twice("commands", "name"), "commands[1]: duplicate command T.c.SET");
    assert_eq!(twice("commands", "opcode"), "commands[1]: duplicate command T.c.NO_OP");
    assert_eq!(twice("events", "name"), "events[1]: duplicate event T.c.NoOp");
    assert_eq!(twice("telemetryChannels", "name"), "telemetryChannels[1]: duplicate channel T.c.Volts");
    assert_eq!(twice("telemetryChannels", "id"), "telemetryChannels[1]: duplicate channel id 3");

    let argument = |json: &mut Value| json["commands"][0]["formalParams"][1]["name"] = json!("color");
    assert_eq!(problem(&argument), "commands[0]: duplicate argument color");
    let argument = |json: &mut Value| json["events"][1]["formalParams"][1]["name"] = json!("color");
    assert_eq!(problem(&argument), "events[1]: duplicate argument color");

    let constant = |json: &mut Value| json["typeDefinitions"][3]["enumeratedConstants"][1]["name"] = json!("RED");
    // A type is read when the first item that uses it is: the message starts with that item.
    assert!(problem(&constant).ends_with("T.Color: duplicate enum constant RED"), "{}", problem(&constant));
    let constant = |json: &mut Value| json["typeDefinitions"][3]["enumeratedConstants"][1]["value"] = json!(0);
    assert!(problem(&constant).ends_with("T.Color: duplicate enum constant value 0 (GREEN)"), "{}", problem(&constant));
    let member = |json: &mut Value| json["typeDefinitions"][5]["members"]["c"]["index"] = json!(1);
    assert_eq!(problem(&member), "type T.Mixed: member c: duplicate index 1 (member a)");

    let u8 = json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
    let parameters = |second: Value| {
        problem(&|json| json["parameters"] = json!([{"name": "T.c.P", "id": 1, "type": u8}, second.clone()]))
    };
    assert_eq!(parameters(json!({"name": "T.c.P", "id": 2, "type": u8})), "parameters[1]: duplicate parameter T.c.P");
    assert_eq!(parameters(json!({"name": "T.c.Q", "id": 1, "type": u8})), "parameters[1]: duplicate parameter id 1");
}

#[test]
fn an_xml_dictionary_is_named_as_such() {
    let e = Dictionary::parse("TopologyAppDictionary.xml", "<?xml version='1.0'?>\n<dictionary/>").unwrap_err();
    assert!(e.problem.starts_with("an XML dictionary is not read"), "{e}");
}

/// F Prime v3 has a packet type field of 4 bytes and a dictionary without the framework types.
#[test]
fn the_packet_type_of_a_dictionary_of_version_3_is_four_bytes() {
    let descriptor = |version: Option<&str>, defined: bool| {
        let mut json: Value = serde_json::from_str(DICT).unwrap();
        if let Some(version) = version {
            json["metadata"] = json!({"frameworkVersion": version});
        }
        if defined {
            json["typeDefinitions"].as_array_mut().unwrap().push(json!({
                "kind": "alias", "qualifiedName": "FwPacketDescriptorType",
                "type": {"name": "U8", "kind": "integer", "size": 8, "signed": false},
                "underlyingType": {"name": "U8", "kind": "integer", "size": 8, "signed": false},
            }));
        }
        Dictionary::parse("d.json", &json.to_string()).unwrap().config_type("FwPacketDescriptorType", Type::U16)
    };
    assert_eq!(descriptor(Some("v3.6.0"), false), Type::U32);
    assert_eq!(descriptor(Some("3.5.1-2-gabc"), false), Type::U32);
    assert_eq!(descriptor(Some("v4.0.0"), false), Type::U16);
    assert_eq!(descriptor(Some("devel"), false), Type::U16);
    assert_eq!(descriptor(Some("0"), false), Type::U16);
    assert_eq!(descriptor(None, false), Type::U16);
    assert_eq!(descriptor(Some("v3.6.0"), true), Type::U8);
}

#[test]
fn a_type_that_contains_itself_is_rejected() {
    let mut json: Value = serde_json::from_str(DICT).unwrap();
    json["typeDefinitions"].as_array_mut().unwrap().push(json!({
        "kind": "array", "qualifiedName": "T.Loop", "size": 2,
        "elementType": {"name": "T.Loop", "kind": "qualifiedIdentifier"}
    }));
    let e = Dictionary::parse("bad.json", &json.to_string()).unwrap_err();
    assert_eq!(e.problem, "type T.Loop: type T.Loop contains itself");
}

#[test]
fn format_strings_are_filled() {
    let dict = dict();
    let (u32t, f64t) = (Type::U32, Type::Float { bits: 64 });
    let u64t = Type::Int { bits: 64, signed: false };
    let i32t = Type::Int { bits: 32, signed: true };
    let text = Type::String { max: 10 };
    type Case<'a> = (&'a str, Vec<(&'a Type, Value)>, &'a str);
    let cases: Vec<Case> = vec![
        ("no fields", vec![], "no fields"),
        ("{} and {}", vec![(&u32t, json!(7)), (&text, json!("abc"))], "7 and abc"),
        ("0x{x} {X} {o} {d}", vec![(&u32t, json!(255)); 4], "0xff FF 377 255"),
        ("{.2f}|{f}|{8.3f}", vec![(&f64t, json!(1.5)); 3], "1.50|1.500000|   1.500"),
        ("{e} {.1e}", vec![(&f64t, json!(12345.678)); 2], "1.234568e+04 1.2e+04"),
        ("{c}", vec![(&u32t, json!(65))], "A"),
        ("{}", vec![(&u64t, json!("18446744073709551615"))], "18446744073709551615"),
        ("{} {} {}", vec![(&f64t, json!(2.0)), (&f64t, json!(0.1)), (&f64t, json!("NaN"))], "2.0 0.1 NaN"),
        ("{} {}", vec![(&f64t, json!(1e20)), (&f64t, json!(1.5e-7))], "1e+20 1.5e-7"),
        ("{}", vec![(&Type::Bool, json!(true))], "true"),
        ("{{}} {}", vec![(&u32t, json!(1))], "{} 1"),
        ("{} {}", vec![(&u32t, json!(1))], "1 {}"),
        ("{x}", vec![(&text, json!("abc"))], "{x}"),
        // Sign and magnitude, a real `g`, non-finite values.
        (
            "{x} {o} {04x} {5d}|",
            vec![(&i32t, json!(-255)), (&i32t, json!(-8)), (&i32t, json!(-1)), (&i32t, json!(-42))],
            "-ff -10 -001   -42|",
        ),
        (
            "{g} {g} {.3g} {g}",
            vec![(&f64t, json!(100.0)), (&f64t, json!(1234567.0)), (&f64t, json!(0.000012345)), (&f64t, json!(0.5))],
            "100 1.23457e+06 1.23e-05 0.5",
        ),
        (
            "{f} {.2f} {e} {g} {8.1f}|",
            vec![
                (&f64t, json!("NaN")),
                (&f64t, json!("Infinity")),
                (&f64t, json!("-Infinity")),
                (&f64t, json!("NaN")),
                (&f64t, json!("-Infinity")),
            ],
            "nan inf -inf nan     -inf|",
        ),
    ];
    for (template, values, expected) in cases {
        let values: Vec<_> = values.iter().map(|(t, v)| (*t, v)).collect();
        assert_eq!(dict.format(template, &values), expected, "{template}");
    }
    let array = Type::Array { name: "A".into(), size: 2, element: Box::new(text.clone()), format: None };
    assert_eq!(dict.display(&array, &json!(["a", "b"])), r#"["a","b"]"#);
    let mixed = json!({"a": "RED", "b": [7, 8], "c": [1, 2, 3]});
    let shown = dict.display(&dict.types["T.Mixed"], &mixed);
    assert_eq!(shown, r#"{"a":"RED","b":[7,8],"c":[1,2,3]}"#);
    assert_eq!(dict.max_size(&dict.types["T.Mixed"]), 8);
    assert_eq!(dict.max_size(&Type::String { max: 10 }), 12);
}

/// What Python's `str.format` writes for the same field and value, with a width, the `0` flag and a
/// precision under each conversion. The Python GDS fills `{05c}` as `{:05c}`.
#[test]
fn a_width_a_zero_flag_and_a_precision_are_those_of_python() {
    let dict = dict();
    let int = |bits, signed| Type::Int { bits, signed };
    let (i32t, i64t, u64t, f64t) = (int(32, true), int(64, true), int(64, false), Type::Float { bits: 64 });
    let u32t = Type::U32;
    let cases = [
        (&u32t, json!(65), "{c}|{1c}|{5c}|{05c}", "A|A|    A|0000A"),
        (&u32t, json!(233), "{4c}|{04c}", "   é|000é"),
        (&u64t, json!("65"), "{5c}|{05c}", "    A|0000A"),
        (&u32t, json!(255), "{7d}|{07d}|{7x}|{07X}|{7o}|{07o}", "    255|0000255|     ff|00000FF|    377|0000377"),
        (&i32t, json!(-255), "{d}|{7d}|{07d}|{2d}", "-255|   -255|-000255|-255"),
        (&i32t, json!(-255), "{x}|{7x}|{07x}|{7X}|{07X}", "-ff|    -ff|-0000ff|    -FF|-0000FF"),
        (&i32t, json!(-255), "{o}|{7o}|{07o}", "-377|   -377|-000377"),
        (&i64t, json!("-65"), "{6d}|{06d}|{06x}", "   -65|-00065|-00041"),
        // An integer under a conversion of a float: one of 64 bits is text in the record.
        (&u32t, json!(65), "{.1f}|{8.1f}|{08.1f}|{10.1e}|{5g}|{05g}", "65.0|    65.0|000065.0|   6.5e+01|   65|00065"),
        (&i64t, json!("-65"), "{f}|{8.1f}|{08.1f}", "-65.000000|   -65.0|-00065.0"),
        (&i64t, json!("-65"), "{.1e}|{10.1E}|{010.1e}|{6g}|{06g}", "-6.5e+01|  -6.5E+01|-006.5e+01|   -65|-00065"),
        (
            &u64t,
            json!("18446744073709551615"),
            "{f}|{.3e}|{g}|{12.3G}",
            "18446744073709551616.000000|1.845e+19|1.84467e+19|    1.84E+19",
        ),
        (&f64t, json!(-2.5), "{f}|{8.2f}|{08.2f}|{.0f}|{8.0F}", "-2.500000|   -2.50|-0002.50|-2|      -2"),
        (&f64t, json!(-2.5), "{e}|{12.2e}|{012.2E}|{.0e}", "-2.500000e+00|   -2.50e+00|-0002.50E+00|-2e+00"),
        (&f64t, json!(-2.5), "{g}|{8.1g}|{08.2G}|{.0g}", "-2.5|      -2|-00002.5|-2"),
        (&f64t, json!("-Infinity"), "{f}|{8.2f}|{08.2f}|{8E}|{08g}", "-inf|    -inf|-0000inf|    -INF|-0000inf"),
        (&f64t, json!("NaN"), "{f}|{8.2F}|{08.2f}|{8e}|{08G}", "nan|     NAN|00000nan|     nan|00000NAN"),
        (&Type::Bool, json!(true), "{d}|{3d}|{03x}|{03o}|{.1f}|{8.1e}|{03g}", "1|  1|001|001|1.0| 1.0e+00|001"),
    ];
    let differences: Vec<String> = cases
        .iter()
        .map(|(ty, value, template, python)| (dict.format(template, &[(*ty, value); 8]), template, python))
        .filter(|(shown, _, python)| shown != *python)
        .map(|(shown, template, python)| format!("{template}: {shown:?}, and {python:?} in Python"))
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

/// Python refuses these fields and the Python GDS loses the event: `docs/migrating-from-fprime-gds.md`.
#[test]
fn a_field_python_refuses_is_filled_without_what_does_not_apply() {
    let dict = dict();
    let value = json!(65);
    let shown = |template: &str| dict.format(template, &[(&Type::U32, &value); 4]);
    assert_eq!(shown("{5D}|{5u}|{05O}|{5C}"), "   65|   65|00101|    A");
    assert_eq!(shown("{+d}|{+05d}|{+.1f}|{+5c}"), "+65|+0065|+65.0|    A");
    assert_eq!(shown("{.2d}|{5.2x}|{5.2c}"), "65|   41|    A");
}

/// A 32-bit float of the flight software is carried as the 64-bit number of the same value: without a
/// precision it is written with the digits of 32 bits, as it was typed, not with those of 64.
#[test]
fn a_32_bit_float_is_written_with_the_digits_of_32_bits() {
    let dict = dict();
    let shown = |ty: Type, value: f64| dict.format("{}", &[(&ty, &json!(value))]);
    assert_eq!(shown(Type::Float { bits: 32 }, f64::from(-3.4e38_f32)), "-3.4e+38");
    assert_eq!(shown(Type::Float { bits: 32 }, f64::from(0.1_f32)), "0.1");
    assert_eq!(shown(Type::Float { bits: 32 }, 1.5), "1.5");
    // The same number as a 64-bit float keeps every digit, and so does one that is no 32-bit float.
    assert_eq!(shown(Type::Float { bits: 64 }, f64::from(0.1_f32)), "0.10000000149011612");
    assert_eq!(shown(Type::Float { bits: 32 }, 0.1), "0.1");
    assert_eq!(shown(Type::Float { bits: 32 }, 1e300), "1e+300");
}

/// The FPP-style vectors recorded from the Python GDS (`format_string_template`): the same values shown.
#[test]
fn format_strings_match_the_python_fixture() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/vectors/format_strings.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let dict = dict();
    let (mut checked, mut recorded) = (0, 0);
    for vector in fixture["vectors"].as_array().unwrap() {
        let (Some(expected), Some(values)) = (vector["expected"].as_str(), vector["values"].as_array()) else {
            continue;
        };
        if vector["style"] != "fpp" {
            continue;
        }
        // Recorded vectors name the type of each value; asserted ones do not.
        let typed: Vec<(Type, &Value)> = values
            .iter()
            .enumerate()
            .map(|(index, v)| match (vector["types"][index].as_str(), v) {
                (Some("float"), _) => (Type::Float { bits: 64 }, v),
                (Some("string"), _) => (Type::String { max: 80 }, v),
                (None, Value::Number(n)) if n.is_f64() => (Type::Float { bits: 64 }, v),
                (_, Value::Number(n)) => (Type::Int { bits: 64, signed: n.is_i64() }, v),
                _ => (Type::String { max: 80 }, v),
            })
            .collect();
        recorded += usize::from(vector["origin"] == "recorded");
        let refs: Vec<_> = typed.iter().map(|(t, v)| (t, *v)).collect();
        // `{}` writes a float in the shortest text that reads back: the same number, not the same text.
        let ours = dict.format(vector["template"].as_str().unwrap(), &refs);
        let same = |a: &str, b: &str| match (a.parse::<f64>(), b.parse::<f64>()) {
            (Ok(a), Ok(b)) => a == b || (a.is_nan() && b.is_nan()),
            _ => a == b,
        };
        let equal = ours.split(' ').count() == expected.split(' ').count()
            && ours.split(' ').zip(expected.split(' ')).all(|(a, b)| same(a, b));
        assert!(equal, "{ours}: {vector}");
        checked += 1;
    }
    assert!(checked >= 24 && recorded >= 16, "only {checked} vectors checked, {recorded} recorded");
}

/// Channels of array and struct type: each leaf goes through the format string of its
/// array element or struct member.
#[test]
fn element_and_member_format_strings_are_applied_to_channel_values() {
    let dict = dict();
    let hex = Type::Array { name: "A".into(), size: 2, element: Box::new(Type::U32), format: Some("0x{x}".into()) };
    assert_eq!(dict.display_channel(&hex, &json!([255, 16])), r#"["0xff","0x10"]"#);
    let member = |name: &str, ty: Type, count, format: Option<&str>| Member {
        name: name.into(),
        ty,
        count,
        format: format.map(str::to_string),
        description: None,
    };
    let members = vec![
        member("ratio", Type::Float { bits: 32 }, None, Some("{.2f} V")),
        member("pair", Type::U32, Some(2), Some("{03d}")),
        member("inner", hex.clone(), None, None),
        member("plain", Type::U32, None, None),
    ];
    let ty = Type::Struct { name: "S".into(), members };
    let value = json!({"ratio": 1.5, "pair": [1, 2], "inner": [1, 2], "plain": 7});
    let expected = r#"{"ratio":"1.50 V","pair":["001","002"],"inner":["0x1","0x2"],"plain":7}"#;
    assert_eq!(dict.display_channel(&ty, &value), expected);
    let members = json!({"ratio": "1.50 V", "pair": ["001", "002"], "inner": ["0x1", "0x2"], "plain": "7"});
    assert_eq!(dict.display_channel_members(&ty, &value), Some(members));
}

/// Without a format string the text of an array or a struct is its value: `[0,1]`, not `["0","1"]`.
/// A 64-bit integer is text in the value (API-4), and stays so.
#[test]
fn members_without_a_format_string_are_shown_as_the_record_has_them() {
    let dict = dict();
    let array = |element: Type| Type::Array { name: "A".into(), size: 2, element: Box::new(element), format: None };
    assert_eq!(dict.display_channel(&array(Type::U32), &json!([0, 1])), "[0,1]");
    assert_eq!(dict.display_channel(&array(Type::Float { bits: 32 }), &json!([0.5, "NaN"])), r#"[0.5,"NaN"]"#);
    assert_eq!(dict.display_channel(&array(Type::Bool), &json!([true, false])), "[true,false]");
    assert_eq!(dict.display_channel(&array(Type::String { max: 8 }), &json!(["a", "b"])), r#"["a","b"]"#);
    let wide = dict.decode(&array(Type::Int { bits: 64, signed: false }), &mut Reader::new(&[0xff; 16])).unwrap();
    let text = r#"["18446744073709551615","18446744073709551615"]"#;
    assert_eq!(
        (
            wide.to_string().as_str(),
            dict.display_channel(&array(Type::Int { bits: 64, signed: false }), &wide).as_str()
        ),
        (text, text)
    );
    assert_eq!(dict.display_channel_members(&array(Type::U32), &json!([0, 1])), Some(json!(["0", "1"])));
}

#[test]
fn time_tags_are_base_context_seconds_microseconds() {
    let bytes = [0, 2, 9, 0, 0, 0, 5, 0, 0, 0, 7, 0xFF];
    let mut r = Reader::new(&bytes);
    let time = dict().decode_time(&mut r).unwrap();
    assert_eq!((time.base, time.context, time.seconds, time.microseconds), (2, 9, 5, 7));
    assert_eq!(r.remaining(), 1);
    assert!(dict().decode_time(&mut Reader::new(&bytes[..5])).is_err());
}

/// A dictionary with the given type definitions, one event format and nothing else.
fn hostile(types: Value, event_format: &str) -> Result<Dictionary, String> {
    let event =
        json!({"name": "T.c.Ev", "id": 1, "severity": "ACTIVITY_HI", "format": event_format, "formalParams": []});
    let text = json!({"typeDefinitions": types, "commands": [], "events": [event], "telemetryChannels": []});
    Dictionary::parse("hostile.json", &text.to_string()).map_err(|e| e.problem)
}

fn u8_ref() -> Value {
    json!({"kind": "integer", "size": 8, "signed": false})
}

fn named(name: &str) -> Value {
    json!({"kind": "qualifiedIdentifier", "name": name})
}

fn problem(types: Value) -> String {
    hostile(types, "").err().unwrap()
}

#[test]
fn a_chain_of_aliases_deeper_than_the_limit_is_refused() {
    let mut types = vec![json!({"kind": "alias", "qualifiedName": "A0", "type": u8_ref()})];
    for n in 1..=5000 {
        types.push(json!({"kind": "alias", "qualifiedName": format!("A{n}"), "type": named(&format!("A{}", n - 1))}));
    }
    assert!(problem(json!(types)).contains("nested more than 64 deep"));
}

#[test]
fn a_type_that_expands_without_bound_is_refused() {
    // Each struct holds two of the one before: 2^40 nodes if expanded.
    let mut types = vec![json!({"kind": "alias", "qualifiedName": "S0", "type": u8_ref()})];
    for n in 1..=40 {
        let inner = named(&format!("S{}", n - 1));
        let members = json!({"a": {"type": inner, "index": 0}, "b": {"type": inner, "index": 1}});
        types.push(json!({"kind": "struct", "qualifiedName": format!("S{n}"), "members": members}));
    }
    let problem = problem(json!(types));
    assert!(
        problem.contains("expands to more than 100000 types") || problem.contains("encoded size exceeds"),
        "{problem}"
    );
}

/// A dictionary of `channels` channels, each of a type that expands to 99,100 types: under the bound of one type.
fn wide(channels: usize) -> Result<Dictionary, String> {
    let bytes: serde_json::Map<String, Value> =
        (0..1000).map(|i| (format!("m{i}"), json!({"type": u8_ref(), "index": i}))).collect();
    let rows: serde_json::Map<String, Value> =
        (0..99).map(|i| (format!("m{i}"), json!({"type": named("A"), "index": i}))).collect();
    let types = json!([
        {"kind": "struct", "qualifiedName": "A", "members": bytes},
        {"kind": "struct", "qualifiedName": "B", "members": rows},
    ]);
    let channels: Vec<Value> =
        (0..channels).map(|i| json!({"name": format!("c.C{i}"), "id": i, "type": named("B")})).collect();
    let text = json!({"typeDefinitions": types, "commands": [], "events": [], "telemetryChannels": channels});
    Dictionary::parse("wide.json", &text.to_string()).map_err(|e| e.problem)
}

#[test]
fn types_that_together_expand_beyond_the_bound_of_a_dictionary_are_refused() {
    // Each use of a type is expanded again: 3,000 such channels took tens of gigabytes.
    assert_eq!(wide(1).unwrap().channels.len(), 1);
    let problem = wide(12).err().unwrap();
    assert!(problem.starts_with("telemetryChannels[9]: "), "{problem}");
    assert!(problem.ends_with("the dictionary expands to more than 1000000 types in all"), "{problem}");
    assert!(wide(3000).is_err());
    // A real dictionary is far below the bound.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/dictionary/RefTopologyDictionary.json");
    assert!(Dictionary::load(std::path::Path::new(path)).is_ok());
}

#[test]
fn oversized_arrays_members_and_strings_are_refused() {
    let array = |size: u64, element: Value| json!([{"kind": "array", "qualifiedName": "A", "size": size, "elementType": element}]);
    assert_eq!(problem(array(u64::MAX, u8_ref())), "type A: encoded size exceeds 1048576 bytes");
    assert_eq!(problem(array(2_000_000, u8_ref())), "type A: encoded size exceeds 1048576 bytes");
    let string = json!({"kind": "string", "size": 4_000_000_000u64});
    assert_eq!(problem(array(1, string)), "type A: encoded size exceeds 1048576 bytes");
    let member = json!({"m": {"type": u8_ref(), "index": 0, "size": u64::MAX}});
    let types = json!([{"kind": "struct", "qualifiedName": "S", "members": member}]);
    assert_eq!(problem(types), "type S: encoded size exceeds 1048576 bytes");
    // Arrays of arrays whose sizes multiply past 64 bits.
    let types = json!([
        {"kind": "array", "qualifiedName": "A", "size": 1u64 << 20, "elementType": u8_ref()},
        {"kind": "array", "qualifiedName": "B", "size": 1u64 << 50, "elementType": named("A")},
    ]);
    assert!(problem(types).contains("encoded size exceeds"));
}

#[test]
fn an_array_of_elements_without_size_is_refused() {
    let types = json!([
        {"kind": "struct", "qualifiedName": "Empty", "members": {}},
        {"kind": "array", "qualifiedName": "A", "size": 1_000_000_000, "elementType": named("Empty")},
    ]);
    assert_eq!(problem(types), "type A: array element has no size");
}

#[test]
fn max_size_does_not_overflow() {
    let huge = Type::Array { name: "A".into(), size: usize::MAX, element: Box::new(Type::U32), format: None };
    assert_eq!(dict().max_size(&huge), usize::MAX);
}

#[test]
fn a_format_field_that_is_not_ascii_or_is_too_wide_is_left_as_written() {
    let d = dict();
    let one = json!(1);
    let value = [(&Type::U32, &one)];
    assert_eq!(d.format("{é}", &value), "{é}");
    assert_eq!(d.format("{3é}", &value), "{3é}");
    assert_eq!(d.format("{100000000d}", &value), "{100000000d}");
    assert_eq!(d.format("{.100000000f}", &value), "{.100000000f}");
    assert_eq!(d.format("{513d}", &value), "{513d}");
    assert_eq!(d.format("{512d}", &value).len(), 512);
}

#[test]
fn a_field_left_as_written_takes_its_own_value_only() {
    let d = dict();
    let i8t = Type::Int { bits: 8, signed: true };
    let (negative, seven) = (json!(-1), json!(7));
    // -1 is no character.
    let values = [(&i8t, &negative), (&Type::U32, &seven)];
    assert_eq!(d.format("Key {c} at level {}", &values), "Key {c} at level 7");
    assert_eq!(d.format("{{{c}}} at level {}", &values), "{{c}} at level 7");
    // A brace that opens no field takes no value.
    assert_eq!(d.format("a } b {} c {} d {", &values), "a } b -1 c 7 d {");
    assert_eq!(d.format("a { b {} c {}", &values), "a { b -1 c 7");
}

#[test]
fn an_oversized_format_field_is_a_load_error_naming_the_definition() {
    let problem = hostile(json!([]), "value {100000000d}").err().unwrap();
    assert_eq!(problem, "event T.c.Ev: format field {100000000d}: width or precision above 512");
    assert!(hostile(json!([]), "value {08x} {é}").is_ok());
}

#[test]
fn a_number_in_escaped_braces_is_text_and_not_an_oversized_field() {
    let format = |template: &str| hostile(json!([]), template).map(|d| d.format(template, &[]));
    assert_eq!(format("Limits {{0..1023}} exceeded").unwrap(), "Limits {0..1023} exceeded");
    assert_eq!(format("{{513}}").unwrap(), "{513}");
    // A field between escaped braces is still one.
    let problem = format("{{0..1023}} {{{1023d}}}").unwrap_err();
    assert_eq!(problem, "event T.c.Ev: format field {1023d}: width or precision above 512");
}

#[test]
fn a_command_float_beyond_f32_is_rejected() {
    let d = dict();
    let f32 = Type::Float { bits: 32 };
    let encode = |value: Value| d.encode(&f32, &value, &mut Vec::new()).map_err(|e| e.0);
    assert!(encode(json!(1e39)).unwrap_err().ends_with("is out of range for F32"));
    assert!(encode(json!("-1e39")).unwrap_err().ends_with("is out of range for F32"));
    assert!(encode(json!(3.4e38)).is_ok());
    // Not finite is sent only when asked for by name.
    assert!(encode(json!("Infinity")).is_ok() && encode(json!("NaN")).is_ok());
    assert!(d.encode(&Type::Float { bits: 64 }, &json!(1e39), &mut Vec::new()).is_ok());
}

/// `small.json` with a length prefix of strings (`FwSizeStoreType`) of `bits` bits.
fn with_size_store(bits: u8) -> Dictionary {
    let mut json: Value = serde_json::from_str(DICT).unwrap();
    let ty = json!({"name": format!("U{bits}"), "kind": "integer", "size": bits, "signed": false});
    let types = json["typeDefinitions"].as_array_mut().unwrap();
    let alias = types.iter_mut().find(|t| t["qualifiedName"] == "FwSizeStoreType").unwrap();
    (alias["type"], alias["underlyingType"]) = (ty.clone(), ty);
    Dictionary::parse("size.json", &json.to_string()).unwrap()
}

#[test]
fn a_string_longer_than_its_length_prefix_counts_is_rejected() {
    // F Prime refuses it too (`serializeSize`): the length would be sent without its high bits.
    for (bits, longest) in [(8, 255), (16, 65535)] {
        let d = with_size_store(bits);
        let ty = Type::String { max: longest + 45 };
        let encode = |length: usize| {
            let mut out = Vec::new();
            d.encode(&ty, &json!("A".repeat(length)), &mut out).map(|()| out).map_err(|e| e.0)
        };
        let prefix = &(longest as u64).to_be_bytes()[8 - usize::from(bits / 8)..];
        assert_eq!(encode(longest).unwrap(), [prefix, "A".repeat(longest).as_bytes()].concat());
        let expected = format!("string of {} bytes exceeds the {longest} its U{bits} length counts", longest + 1);
        assert_eq!(encode(longest + 1).unwrap_err(), expected);
    }
    let d = with_size_store(64);
    let mut out = Vec::new();
    d.encode(&Type::String { max: 2 }, &json!("ab"), &mut out).unwrap();
    assert_eq!(out, [0, 0, 0, 0, 0, 0, 0, 2, b'a', b'b']);
}

#[test]
fn digits_of_another_script_are_not_a_number() {
    let d = dict();
    let u8 = Type::Int { bits: 8, signed: false };
    assert!(d.encode(&u8, &json!("\u{661}\u{662}"), &mut Vec::new()).is_err());
    assert!(d.encode(&Type::Float { bits: 32 }, &json!("\u{661}.5"), &mut Vec::new()).is_err());
    assert!(d.encode(&u8, &json!(" 12 "), &mut Vec::new()).is_ok());
}

#[test]
fn a_float_literal_beyond_a_double_is_refused() {
    let d = dict();
    for bits in [32, 64] {
        let encode = |text: &str| d.encode(&Type::Float { bits }, &json!(text), &mut Vec::new());
        for text in ["1e400", "-1e400", "1e999"] {
            assert!(encode(text).is_err(), "F{bits} {text}");
        }
        assert!(encode("inf").is_ok() && encode("-inf").is_ok() && encode("nan").is_ok());
    }
}

/// Every text of `fixtures/command-args/table.json` gives the bytes the Python GDS sends, or is refused as it refuses it.
#[test]
fn argument_text_is_read_as_the_python_gds_reads_it() {
    let d = dict();
    let table = include_str!("../../../fixtures/command-args/table.json");
    let (mut checked, mut overflow, mut foreign) = (0, 0, 0);
    for line in table.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let name = row["type"].as_str().unwrap();
        let ty = match name {
            "bool" => Type::Bool,
            "F32" => Type::Float { bits: 32 },
            "F64" => Type::Float { bits: 64 },
            _ => Type::Int { bits: name[1..].parse().unwrap(), signed: name.starts_with('I') },
        };
        let mut out = Vec::new();
        let ours = d
            .encode(&ty, &row["text"], &mut out)
            .ok()
            .map(|_| out.iter().map(|b| format!("{b:02x}")).collect::<String>());
        // On purpose: a literal beyond a double is refused here, the Python GDS sends infinity.
        let text = row["text"].as_str().unwrap_or_default().to_lowercase();
        let infinity = ["7f800000", "ff800000", "7ff0000000000000", "fff0000000000000"];
        if ours.is_none() && !text.contains("inf") && row["bytes"].as_str().is_some_and(|b| infinity.contains(&b)) {
            overflow += 1;
            continue;
        }
        // On purpose: only ASCII digits and ASCII white space are read, the Python GDS takes those of any script.
        if ours.is_none() && !row["text"].as_str().unwrap_or_default().trim().is_ascii() {
            foreign += 1;
            continue;
        }
        assert_eq!(ours.as_deref(), row["bytes"].as_str(), "{name} given {}", row["text"]);
        checked += 1;
    }
    assert!(
        checked > 800 && overflow > 0 && foreign > 0,
        "{checked} rows, {overflow} overflowing, {foreign} not ASCII"
    );
}

/// Every number of `fixtures/command-args/json-table.json`, written in the JSON text of a struct or given as
/// the text of a scalar argument, gives the bytes the Python GDS sends, or is refused. A member given as
/// text, which the Python GDS refuses, is taken as that text is alone.
#[test]
fn json_numbers_are_read_as_the_python_gds_reads_them() {
    let d = dict();
    let scalar = |name: &str| match name {
        "F32" => Type::Float { bits: 32 },
        "F64" => Type::Float { bits: 64 },
        _ => Type::Int { bits: name[1..].parse().unwrap(), signed: name.starts_with('I') },
    };
    let members = ["I8", "I16", "I32", "I64", "U8", "U16", "U32", "U64", "F32", "F64"].map(|name| Member {
        name: name.to_lowercase(),
        ty: scalar(name),
        count: None,
        format: None,
        description: None,
    });
    let scalars = Type::Struct { name: "Ref.ScalarStruct".into(), members: members.to_vec() };
    let (mut checked, mut refused, mut stricter, mut as_text) = (0, 0, 0, 0);
    for line in include_str!("../../../fixtures/command-args/json-table.json").lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let ty = if row["member"].is_null() { scalar(row["type"].as_str().unwrap()) } else { scalars.clone() };
        let mut out = Vec::new();
        let ours = d
            .encode(&ty, &row["text"], &mut out)
            .ok()
            .map(|_| out.iter().map(|b| format!("{b:02x}")).collect::<String>());
        checked += 1;
        // What is sent is what the Python GDS sends. Refused here and sent there: a literal beyond the
        // type or beyond 64 bits, `NaN` and `Infinity`, which are no JSON.
        match (&ours, row["bytes"].as_str()) {
            // `-0` is the negative zero here, as `-0.0`.
            (Some(_), Some(_)) if row["text"].as_str().is_some_and(|t| t.contains(": -0,") || t.contains(": -0}")) => {}
            (Some(ours), None) if member_text(&row).is_some() => {
                let mut alone = Vec::new();
                d.encode(&scalar(row["type"].as_str().unwrap()), &member_text(&row).unwrap(), &mut alone).unwrap();
                let alone = alone.iter().map(|b| format!("{b:02x}")).collect::<String>();
                assert!(alone.contains(|c| c != '0') && ours.contains(&alone), "{} given {}", row["type"], row["text"]);
                as_text += 1;
            }
            (Some(ours), theirs) => assert_eq!(Some(ours.as_str()), theirs, "{} given {}", row["type"], row["text"]),
            (None, theirs) => {
                refused += 1;
                stricter += usize::from(theirs.is_some());
            }
        }
    }
    assert!(
        checked == 3500 && refused > 1000 && stricter < 400 && as_text == 12,
        "{checked} rows, {refused} refused, {stricter} only here, {as_text} members as text"
    );
}

/// The member a row of `json-table.json` writes as text, when it does.
fn member_text(row: &Value) -> Option<Value> {
    let given: Value = serde_json::from_str(row["text"].as_str()?).ok()?;
    given.get(row["member"].as_str()?).filter(|member| member.is_string()).cloned()
}

/// Inside an array or a struct given as JSON text a member is taken in the forms it has alone, and an
/// integer is exact over the whole range of 64 bits.
#[test]
fn json_text_members_have_the_type_of_the_member() {
    let d = dict();
    let pair = &d.types["T.Pair"];
    let answer = |text: &str| d.encode(pair, &json!(text), &mut Vec::new()).map_err(|e| e.0);
    assert!(answer("[1, 2]").is_ok());
    // Text is read as it is for an integer given alone.
    let mut out = Vec::new();
    d.encode(pair, &json!(r#"[1, "0x2"]"#), &mut out).unwrap();
    assert_eq!(out, [0, 1, 0, 2]);
    assert!(answer(r#"[1, "two"]"#).unwrap_err().ends_with(r#""two" is not an integer (U16)"#));
    for (text, found) in [
        ("[1, 2.0]", "a number with a fraction"),
        ("[1, null]", "null"),
        ("[1, [2]]", "an array"),
        ("[1, -0]", "a number with a fraction"),
    ] {
        let error = answer(text).unwrap_err();
        assert!(error.ends_with(&format!("an integer is expected, {found} found")), "{text}: {error}");
    }
    let error = answer("[1, 340282366920938463463374607431768211456]").unwrap_err();
    assert!(error.ends_with(" is out of range for U16"), "{error}");
    let wide = Type::Array {
        name: "T.Wide".into(),
        element: Box::new(Type::Int { bits: 64, signed: false }),
        size: 2,
        format: None,
    };
    let mut out = Vec::new();
    d.encode(&wide, &json!("[18446744073709551615, 9007199254740993]"), &mut out).unwrap();
    assert_eq!(out, [u64::MAX.to_be_bytes(), 9007199254740993u64.to_be_bytes()].concat());
    let narrow = Type::Array {
        name: "T.Narrow".into(),
        element: Box::new(Type::Int { bits: 64, signed: true }),
        size: 1,
        format: None,
    };
    let mut out = Vec::new();
    d.encode(&narrow, &json!("[-9223372036854775808]"), &mut out).unwrap();
    assert_eq!(out, i64::MIN.to_be_bytes());
    assert!(d.encode(&narrow, &json!("[9223372036854775808]"), &mut Vec::new()).is_err());
}

/// What the records and the API print for a member is taken back for it: a float that is not finite and
/// an integer as text, at any depth, with the bytes of the same value given alone.
#[test]
fn json_text_members_are_taken_as_the_records_print_them() {
    let d = dict();
    let member = |name: &str, ty: Type| Member { name: name.into(), ty, count: None, format: None, description: None };
    let floats =
        Type::Array { name: "T.Floats".into(), element: Box::new(Type::Float { bits: 64 }), size: 3, format: None };
    let inner = Type::Struct {
        name: "T.Inner".into(),
        members: vec![member("u64", Type::Int { bits: 64, signed: false }), member("f32", Type::Float { bits: 32 })],
    };
    let outer = Type::Struct {
        name: "T.Outer".into(),
        members: vec![member("floats", floats), member("inner", inner), member("on", Type::Bool)],
    };
    let printed = json!({"floats": ["NaN", "Infinity", "-Infinity"], "inner": {"u64": "18446744073709551615", "f32": "NaN"}, "on": "true"});
    let mut alone = Vec::new();
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        d.encode(&Type::Float { bits: 64 }, &groundkit_dictionary::float_json(value), &mut alone).unwrap();
    }
    d.encode(&Type::Int { bits: 64, signed: false }, &json!("18446744073709551615"), &mut alone).unwrap();
    d.encode(&Type::Float { bits: 32 }, &json!("NaN"), &mut alone).unwrap();
    d.encode(&Type::Bool, &json!("true"), &mut alone).unwrap();
    // As a JSON value (the API) and as JSON text (a command line, the REPL, a sequence).
    for given in [printed.clone(), json!(printed.to_string())] {
        let mut out = Vec::new();
        d.encode(&outer, &given, &mut out).unwrap_or_else(|e| panic!("{given}: {e}"));
        assert_eq!(out, alone, "{given}");
    }
    // Text that is no number is refused as it is alone.
    let error = d.encode(&outer, &json!(printed.to_string().replace("Infinity", "big")), &mut Vec::new()).unwrap_err();
    assert!(error.0.contains(r#""big" is not a number (F64)"#), "{error}");
}

/// `small.json` with other widths for the time base and the time context.
fn with_time_types(base_bits: u8, context_bits: u8) -> Dictionary {
    let mut json: Value = serde_json::from_str(DICT).unwrap();
    let types = json["typeDefinitions"].as_array_mut().unwrap();
    types
        .retain(|t| !["FwTimeBaseStoreType", "FwTimeContextStoreType"].contains(&t["qualifiedName"].as_str().unwrap()));
    for (name, bits) in [("FwTimeBaseStoreType", base_bits), ("FwTimeContextStoreType", context_bits)] {
        let ty = json!({"name": format!("U{bits}"), "kind": "integer", "size": bits, "signed": false});
        types.push(json!({"kind": "alias", "qualifiedName": name, "type": ty, "underlyingType": ty}));
    }
    Dictionary::parse("time.json", &json.to_string()).unwrap()
}

#[test]
fn a_time_base_and_context_wider_than_the_defaults_are_kept() {
    let bytes = [0, 1, 0, 2, 1, 2, 0, 0, 3, 0xE8, 0, 0, 1, 0xF4, 0xFF];
    let mut r = Reader::new(&bytes);
    let time = with_time_types(32, 16).decode_time(&mut r).unwrap();
    assert_eq!(
        (u64::from(time.base), u64::from(time.context), time.seconds, time.microseconds),
        (65538, 258, 1000, 500)
    );
    assert_eq!(r.remaining(), 1);
    // The largest values of 32 bits.
    let mut r = Reader::new(&[0xFF; 16]);
    let time = with_time_types(32, 32).decode_time(&mut r).unwrap();
    assert_eq!((u64::from(time.base), u64::from(time.context)), (u64::from(u32::MAX), u64::from(u32::MAX)));
}

#[test]
fn a_time_base_or_context_beyond_32_bits_is_an_error_not_a_truncation() {
    let dict = with_time_types(64, 64);
    let fits = [&[0, 0, 0, 0, 0, 1, 0, 2][..], &[0, 0, 0, 0, 0, 0, 1, 2], &[0, 0, 0, 5, 0, 0, 0, 7]].concat();
    let time = dict.decode_time(&mut Reader::new(&fits)).unwrap();
    assert_eq!((u64::from(time.base), u64::from(time.context), time.seconds, time.microseconds), (65538, 258, 5, 7));
    let mut beyond = fits.clone();
    beyond[3] = 1;
    let error = dict.decode_time(&mut Reader::new(&beyond)).unwrap_err();
    assert_eq!(error.0, "FwTimeBaseStoreType: 4295032834 does not fit 32 bits");
}

#[test]
fn a_command_is_encoded_the_same_whatever_the_time_types() {
    // A command packet holds no time tag: only the sequence file does (see the sequences plugin).
    let (default, wide) = (dict(), with_time_types(32, 16));
    for (name, args) in [("T.c.NO_OP", json!([])), ("T.c.SET", json!(["RED", 7]))] {
        let expected = default.encode_command(name, &args).map(|c| c.bytes).map_err(|e| e.0);
        assert_eq!(wide.encode_command(name, &args).map(|c| c.bytes).map_err(|e| e.0), expected, "{name}");
    }
}
