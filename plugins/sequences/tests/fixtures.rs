//! SEQ-1: every valid sequence of `fixtures/sequences/manifest.json` compiles to the binary of
//! `fprime-seqgen`; every other one is refused with a message naming its file and line.

use groundkit_core::serde_json::{self, Value};
use std::path::{Path, PathBuf};

const PYTHON_INPUT_DIR: &str = "<fprime-gds>/test/fprime_gds/common/tools/input";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sequences")
}

fn compile(case: &Value) -> Result<Vec<u8>, String> {
    let input = fixtures().join(case["input"].as_str().unwrap());
    let dict = groundkit_sequences::load_dictionary(&fixtures().join(case["dictionary"].as_str().unwrap())).unwrap();
    let text = std::fs::read_to_string(&input).unwrap();
    let file = format!("{PYTHON_INPUT_DIR}/{}", input.file_name().unwrap().to_str().unwrap());
    groundkit_sequences::compile(&text, &file, &dict, 0xFFFF, case["continue_on_error"].as_bool().unwrap())
}

#[test]
fn manifest() {
    let manifest: Value = serde_json::from_slice(&std::fs::read(fixtures().join("manifest.json")).unwrap()).unwrap();
    let cases = manifest["sequences"].as_array().unwrap();
    assert_eq!(cases.len(), 37);
    let mut failures = Vec::new();
    for case in cases {
        let name = case["input"].as_str().unwrap();
        let result = compile(case);
        match (case["result"].as_str().unwrap(), result) {
            ("binary", Ok(binary)) => {
                let expected = std::fs::read(fixtures().join(case["expected_file"].as_str().unwrap())).unwrap();
                assert_eq!(expected.len() as u64, case["size"].as_u64().unwrap(), "{name}");
                if binary != expected {
                    failures.push(format!("{name}: binary differs"));
                }
            }
            ("error", Err(message)) => {
                // The message names the line: file:line.
                let line =
                    message.split(&format!("{}:", Path::new(name).file_name().unwrap().to_str().unwrap())).nth(1);
                assert!(line.is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit())), "{name}: {message}");
            }
            (expected, Ok(_)) => failures.push(format!("{name}: compiled, expected {expected}")),
            (expected, Err(message)) => failures.push(format!("{name}: expected {expected}, got error {message}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every fixture input cut at every character, and with characters replaced, compiles or
/// is rejected with a message naming the file; nothing panics (MNT-6).
#[test]
fn damaged_sequences_never_panic() {
    let dict = groundkit_sequences::load_dictionary(&fixtures().join("resources/enhanced_dictionary.json")).unwrap();
    let mut inputs: Vec<_> = std::fs::read_dir(fixtures().join("input")).unwrap().map(|e| e.unwrap().path()).collect();
    inputs.sort();
    let (mut compiled, mut rejected) = (0, 0);
    let mut check = |text: &str, all: bool| match groundkit_sequences::compile(text, "damaged.seq", &dict, 0xFFFF, all)
    {
        Ok(binary) => {
            assert!(binary.len() >= 15);
            compiled += 1;
        }
        Err(message) => {
            assert!(message.contains("damaged.seq"), "{message}");
            rejected += 1;
        }
    };
    for path in inputs.iter().filter(|p| p.extension().is_some_and(|e| e == "seq")) {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let chars: Vec<char> = text.chars().collect();
        for end in 0..chars.len() {
            check(&chars[..end].iter().collect::<String>(), end % 2 == 0);
        }
        for (index, replacement) in (0..chars.len()).zip("\"[{:,\\\n;]}'.-x9R\0\u{e9}".chars().cycle()) {
            let mut changed = chars.clone();
            changed[index] = replacement;
            check(&changed.iter().collect::<String>(), index % 2 == 0);
        }
    }
    assert!(compiled > 1000 && rejected > 1000, "{compiled} compiled, {rejected} rejected");
}

/// A statement with fewer or more arguments than its command takes is refused, naming the line and the
/// command, as a command that is sent (the Python compiler writes such a sequence).
#[test]
fn argument_count() {
    let dict = groundkit_sequences::load_dictionary(&fixtures().join("resources/enhanced_dictionary.json")).unwrap();
    let compile = |text: &str, all: bool| groundkit_sequences::compile(text, "s.seq", &dict, 0xFFFF, all);
    let text = "R00:00:00 cmdDisp.CMD_NO_OP\nR00:00:01 cmdDisp.CMD_NO_OP 1, 2\nR00:00:02 cmdDisp.CMD_STRING\n";
    assert_eq!(compile(text, false).unwrap_err(), "s.seq:2: cmdDisp.CMD_NO_OP takes 0 arguments, 2 given");
    assert_eq!(
        compile(text, true).unwrap_err(),
        "s.seq:2: cmdDisp.CMD_NO_OP takes 0 arguments, 2 given\ns.seq:3: cmdDisp.CMD_STRING takes 1 arguments, 0 given"
    );
    assert!(compile("R00:00:00 cmdDisp.CMD_NO_OP\nR00:00:02 cmdDisp.CMD_STRING \"a\"\n", false).is_ok());
}

/// `check` places every error for an editor: the line and column of the statement, or of the character
/// where the text stops being a sequence.
#[test]
fn diagnostics_carry_line_and_column() {
    let dict = groundkit_sequences::load_dictionary(&fixtures().join("resources/enhanced_dictionary.json")).unwrap();
    let check = |text: &str| -> Vec<(usize, usize, String)> {
        let errors = groundkit_sequences::check(text, &dict, 0xFFFF, true).err().unwrap_or_default();
        errors.into_iter().map(|e| (e.line, e.column, e.message)).collect()
    };
    assert_eq!(
        check(
            "R00:00:00 cmdDisp.CMD_NO_OP
"
        ),
        []
    );
    assert_eq!(
        check(
            "; comment
  R00:00:00 cmdDisp.CMD_NO_OP 1
R00:00:01 cmdDisp.CMD_STRING
"
        ),
        [
            (2, 3, "cmdDisp.CMD_NO_OP takes 0 arguments, 1 given".to_string()),
            (3, 1, "cmdDisp.CMD_STRING takes 1 arguments, 0 given".to_string()),
        ]
    );
    assert_eq!(
        check(
            "R00:00:00 cmdDisp.CMD_NO_OP
R00:00:01 ?
"
        ),
        [(2, 11, "syntax error: unexpected '?'".to_string())]
    );
}

/// A float literal beyond a double is refused, quoted or not: it is not sent as infinity.
#[test]
fn a_float_literal_beyond_a_double_is_refused() {
    let dict = groundkit_sequences::load_dictionary(&fixtures().join("resources/enhanced_dictionary.json")).unwrap();
    let compile = |text: &str| groundkit_sequences::compile(text, "s.seq", &dict, 0xFFFF, false);
    for literal in ["1e999", "-1e999", "\"1e400\""] {
        let error = compile(&format!("R00:00:00 cmdDisp.CMD_FLOAT {literal}\n")).unwrap_err();
        assert!(error.starts_with("s.seq:1: cmdDisp.CMD_FLOAT"), "{error}");
    }
    assert!(compile("R00:00:00 cmdDisp.CMD_FLOAT 1e30\n").is_ok());
}

/// `true` and `false` are values of a Boolean argument, not the numbers 1 and 0.
#[test]
fn a_boolean_for_a_number_is_refused() {
    let dict = groundkit_sequences::load_dictionary(&fixtures().join("resources/enhanced_dictionary.json")).unwrap();
    let compile = |text: &str| groundkit_sequences::compile(text, "s.seq", &dict, 0xFFFF, false);
    for (command, word, expected) in [
        ("CMD_INT", "true", "true is not an integer"),
        ("CMD_INT", "False", "false is not an integer"),
        ("CMD_FLOAT", "true", "true is not a number"),
        ("CMD_ARRAY_INT", "[1, true, 3]", "true is not an integer"),
    ] {
        let error = compile(&format!("R00:00:00 cmdDisp.{command} {word}\n")).unwrap_err();
        assert!(error.starts_with("s.seq:1: ") && error.contains(expected), "{error}");
    }
    assert!(compile("R00:00:00 cmdDisp.CMD_BOOL true\nR00:00:00 cmdDisp.CMD_INT 1\n").is_ok());
}

/// The line format: optional commas between arguments, a comment, a continued line, and what is refused.
#[test]
fn line_format() {
    use groundkit_core::serde_json::json;
    let parse = |text: &str| groundkit_sequences::parser::parse(text);
    let statements = parse(
        "; a comment\n\nR00:00:01.5 a.B 1, -0x10 2.5e1 \"t;x\" 'q' NAME true [1, [2, 3],] \\\n  {x: 1, y: \"[4]\", x: 5} ; end\r\nA2025-015T12:00:00 c.D",
    )
    .unwrap();
    assert_eq!(statements.len(), 2);
    let first = &statements[0];
    assert_eq!(
        (first.line, first.relative, first.time.as_str(), first.mnemonic.as_str()),
        (3, true, "00:00:01.5", "a.B")
    );
    let expected = [
        json!(1),
        json!(-16),
        json!(25.0),
        json!("t;x"),
        json!("q"),
        json!("NAME"),
        json!(true),
        json!([1, [2, 3]]),
        json!({"x": 5, "y": [4]}),
    ];
    assert_eq!(first.args, expected);
    assert_eq!(
        (statements[1].line, statements[1].relative, statements[1].time.as_str()),
        (5, false, "2025-015T12:00:00")
    );
    assert_eq!(parse("R00:00:00 a.B 18446744073709551615").unwrap()[0].args, [json!(u64::MAX)]);
    for (text, line, column) in [
        ("R00:00:00 a.B\nX00:00:00 a.B", 2, 1),
        ("R00:00:0 a.B", 1, 9),
        ("R00:00:00 a.B [1 2]", 1, 18),
        ("R00:00:00 a.B \"open", 1, 20),
        ("R00:00:00 a.B 0o17", 1, 15),
        ("R00:00:00 a.B 12ab", 1, 15),
        ("R00:00:00 a.B {\"x\": 1}", 1, 16),
        ("R00:00:00 a.B 1,", 1, 17),
        ("R00:00:00 a.B [1,\n2]", 1, 18),
    ] {
        let error = parse(text).unwrap_err();
        assert_eq!((error.line, error.column), (line, column), "{text}");
    }
}

/// A dictionary of one command for each of a double, a float and a string.
fn scalars() -> groundkit_core::Dictionary {
    use groundkit_core::serde_json::json;
    let command = |name: &str, opcode: u32, ty: Value| json!({"name": name, "commandKind": "async", "opcode": opcode, "formalParams": [{"name": "v", "type": ty}]});
    let file = json!({
        "typeDefinitions": [],
        "commands": [
            command("c.F64", 1, json!({"name": "F64", "kind": "float", "size": 64})),
            command("c.F32", 2, json!({"name": "F32", "kind": "float", "size": 32})),
            command("c.S", 3, json!({"name": "string", "kind": "string", "size": 80})),
        ],
        "events": [], "telemetryChannels": [],
    });
    groundkit_core::Dictionary::parse("dictionary.json", &file.to_string()).unwrap()
}

/// The bytes of the argument of the one command of a sequence, or the refusal.
fn argument(command: &str) -> Result<Vec<u8>, String> {
    let binary = groundkit_sequences::check(&format!("R00:00:00 {command}\n"), &scalars(), 0xFFFF, false);
    // Header 11, record header 13, packet descriptor 2, opcode 4; checksum 4.
    binary.map(|b| b[30..b.len() - 4].to_vec()).map_err(|e| e[0].message.clone())
}

/// A whole number beyond 128 bits is the float written, as for `fprime-seqgen`: not the largest
/// 128-bit integer.
#[test]
fn a_whole_number_beyond_128_bits_is_the_float_written() {
    let (e42, e38) = (format!("1{}", "0".repeat(42)), format!("2{}", "0".repeat(38)));
    assert_eq!(argument(&format!("c.F64 {e42}")), Ok(1e42f64.to_be_bytes().to_vec()));
    assert_eq!(argument(&format!("c.F64 -{e42}")), Ok((-1e42f64).to_be_bytes().to_vec()));
    assert_eq!(argument(&format!("c.F32 {e38}")), Ok(2e38f32.to_be_bytes().to_vec()));
    // Beyond the type, it is refused.
    let refused = argument(&format!("c.F32 {e42}")).unwrap_err();
    assert!(refused.starts_with("c.F32 errored: v: "), "{refused}");
    // A hexadecimal integer beyond 64 bits is still its value.
    assert_eq!(argument("c.F64 0x10000000000000000"), Ok(18446744073709551616f64.to_be_bytes().to_vec()));
}

/// A number no double holds is no value of any type: a string argument does not take its text.
#[test]
fn a_number_beyond_a_double_is_refused_for_a_string() {
    for number in ["1e999", "-1e999", "1.5e400", "[1, 1e999]"] {
        let refused = argument(&format!("c.S {number}")).unwrap_err();
        assert!(refused.starts_with("c.S errored: ") && refused.ends_with(" is beyond a double"), "{refused}");
    }
    // The same characters between quotes are a text.
    assert_eq!(argument("c.S \"1e999\"").unwrap()[2..], *b"1e999");
}

/// The JSON text a string argument is given for an array or object holds the integers as written: one
/// beyond 64 bits would be rounded to a double, and is refused.
#[test]
fn an_integer_beyond_64_bits_in_the_text_of_a_string_argument_is_refused() {
    for (written, integer) in [
        ("[18446744073709551616]", "18446744073709551616"),
        ("{id: 123456789012345678901}", "123456789012345678901"),
        ("[1, [-9223372036854775809]]", "-9223372036854775809"),
        // A quoted text inside an array is read as JSON.
        ("[\"[18446744073709551616]\"]", "18446744073709551616"),
        (r#"['{"a": [1.5, -18446744073709551616]}']"#, "-18446744073709551616"),
    ] {
        let refused = argument(&format!("c.S {written}")).unwrap_err();
        assert_eq!(refused, format!("c.S errored: v: {integer} is beyond 64 bits and cannot be kept in the text"));
    }
    let largest = "[18446744073709551615, -9223372036854775808]";
    assert_eq!(argument(&format!("c.S {largest}")).unwrap()[2..], *largest.as_bytes());
    // Digits inside a text of the JSON are no integer, and a float is itself.
    let text = r#"['["18446744073709551616", 1e30]']"#;
    assert_eq!(argument(&format!("c.S {text}")).unwrap()[2..], *br#"[["18446744073709551616", 1e+30]]"#);
    // A long integer is named by its first characters.
    let refused = argument(&format!("c.S [{}]", "7".repeat(60))).unwrap_err();
    let named = format!("{}... (60 characters)", "7".repeat(40));
    assert_eq!(refused, format!("c.S errored: v: {named} is beyond 64 bits and cannot be kept in the text"));
    // A type that is no text refuses the array for what it is.
    let refused = argument("c.F64 [18446744073709551616]").unwrap_err();
    assert!(refused.starts_with("c.F64 errored: v: ") && !refused.contains("64 bits"), "{refused}");
}

/// The time of a number is that of its length: 200 000 digits took close to a minute when each digit
/// was read from the start of the number.
#[test]
fn a_long_number_takes_the_time_of_its_length() {
    let start = std::time::Instant::now();
    let read = argument(&format!("c.F64 {}", "1".repeat(200_000)));
    assert!(read.unwrap_err().ends_with(" is not a number (F64)"));
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?} for one number", start.elapsed());
}

/// Arrays and objects nest to 128 levels; one more is a syntax error at its bracket, however many follow
/// (each level is a call of the parser, and a stack that overflows ends the process).
#[test]
fn brackets_nested_beyond_the_limit_are_a_syntax_error() {
    let parse = |text: &str| groundkit_sequences::parser::parse(text);
    let nested = |depth: usize| format!("R00:00:00 a.B {}1{}", "[".repeat(depth), "]".repeat(depth));
    assert_eq!(parse(&nested(128)).unwrap()[0].args.len(), 1);
    for text in [
        nested(129),
        format!("R00:00:00 a.B {}", "[".repeat(50_000)),
        format!("R00:00:00 a.B {}", "{a:".repeat(50_000)),
    ] {
        let error = parse(&text).unwrap_err();
        // 14 characters, 128 brackets, then the one refused.
        let column = if text.contains('{') { 15 + 128 * 3 } else { 15 + 128 };
        assert_eq!((error.line, error.column), (1, column));
    }
    let errors = groundkit_sequences::check(&nested(129), &scalars(), 0xFFFF, true).unwrap_err();
    assert_eq!(errors[0].message, "syntax error: unexpected '['");
}

/// The dictionary of `Ref` with each type definition named changed by `change`.
fn reference(change: impl Fn(&str, &mut Value)) -> groundkit_core::Dictionary {
    let path = fixtures().join("../dictionary/RefTopologyDictionary.json");
    let mut file: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for definition in file["typeDefinitions"].as_array_mut().unwrap() {
        let name = definition["qualifiedName"].as_str().unwrap().to_string();
        change(&name, definition);
    }
    groundkit_core::Dictionary::parse("dictionary.json", &file.to_string()).unwrap()
}

fn constant(definition: &mut Value, name: &str, value: u32) {
    let constants = definition["enumeratedConstants"].as_array_mut().unwrap();
    constants.iter_mut().find(|c| c["name"] == name).unwrap()["value"] = value.into();
}

/// The command of a sequence is the packet a command sent is: its packet type is the value
/// `FW_PACKET_COMMAND` has in the dictionary, as `fprime-seqgen` writes it and `Fw::CmdPacket` requires.
#[test]
fn the_packet_type_of_a_command_is_the_one_of_the_dictionary() {
    let dict = reference(|name, definition| {
        if name == "ComCfg.Apid" {
            constant(definition, "FW_PACKET_COMMAND", 9);
        }
    });
    let binary = groundkit_sequences::check("R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\n", &dict, 2, false).unwrap();
    // Header 11, record header 13; checksum 4. The packet of `fprime-seqgen` for this dictionary.
    assert_eq!(binary[24..binary.len() - 4], [0, 9, 1, 0, 0, 0]);
}

/// A time base field of one byte (`FwTimeBaseStoreType`): the bytes of `fprime-seqgen` with `-t 2`, and
/// "any" is the `TB_DONT_CARE` of the dictionary, which is what `Svc::CmdSequencer` compares with.
#[test]
fn the_time_base_field_has_the_width_and_the_any_of_the_dictionary() {
    let dict = reference(|name, definition| {
        let u8 = serde_json::json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
        match name {
            "FwTimeBaseStoreType" => {
                definition["type"] = u8.clone();
                definition["underlyingType"] = u8;
            }
            "TimeBase" => {
                definition["representationType"] = u8;
                constant(definition, "TB_DONT_CARE", 255);
            }
            _ => {}
        }
    });
    let sequence = "R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\n";
    let hex = |binary: Vec<u8>| binary.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let two = groundkit_sequences::check(sequence, &dict, 2, false).unwrap();
    assert_eq!(hex(two), "000000170000000102ff010000000000000000000000060000010000005e0b39f7");
    let empty = groundkit_sequences::check("; nothing\n", &dict, 2, false).unwrap();
    assert_eq!(hex(empty), "000000040000000002ff08f1c16a");
    let any = groundkit_sequences::check(sequence, &dict, groundkit_sequences::TIMEBASE_ANY, false).unwrap();
    assert_eq!(any[8..10], [0xFF, 0xFF], "the time base, then the context");
    // The dictionary as distributed: 16 bits, and "any" is 0xFFFF.
    let any = groundkit_sequences::check(sequence, &reference(|_, _| {}), groundkit_sequences::TIMEBASE_ANY, false);
    assert_eq!(any.unwrap()[8..11], [0xFF, 0xFF, 0xFF]);
}

/// A whole number beyond 64 bits is a float member of a struct or array argument, with the bytes of the
/// same number written with an exponent, as `fprime-seqgen` gives; an integer member refuses it.
#[test]
fn a_whole_number_beyond_64_bits_is_a_float_member() {
    use groundkit_core::serde_json::json;
    let float = json!({"name": "F64", "kind": "float", "size": 64});
    let u64 = json!({"name": "U64", "kind": "integer", "size": 64, "signed": false});
    let named = |name: &str| json!({"name": name, "kind": "qualifiedIdentifier"});
    let command = |name: &str, opcode: u32, ty: &str| json!({"name": name, "commandKind": "async", "opcode": opcode, "formalParams": [{"name": "v", "type": named(ty)}]});
    let file = json!({
        "typeDefinitions": [
            {"kind": "struct", "qualifiedName": "T.S", "members": {"f": {"type": float, "index": 0}, "u": {"type": u64, "index": 1}}},
            {"kind": "array", "qualifiedName": "T.A", "size": 2, "elementType": float},
        ],
        "commands": [command("c.STRUCT", 1, "T.S"), command("c.ARRAY", 2, "T.A")],
        "events": [], "telemetryChannels": [],
    });
    let dict = groundkit_core::Dictionary::parse("dictionary.json", &file.to_string()).unwrap();
    let compile = |command: &str| {
        let binary = groundkit_sequences::check(&format!("R00:00:00 {command}\n"), &dict, 0xFFFF, false);
        binary.map_err(|e| e[0].message.clone())
    };
    let exponent = compile("c.STRUCT {f: 1e20, u: 1}").unwrap();
    assert_eq!(compile("c.STRUCT {f: 100000000000000000000, u: 1}"), Ok(exponent));
    let exponent = compile("c.ARRAY [1e20, -1e20]").unwrap();
    assert_eq!(compile("c.ARRAY [100000000000000000000, -100000000000000000000]"), Ok(exponent));
    let refused = compile("c.STRUCT {f: 1, u: 100000000000000000000}").unwrap_err();
    assert!(refused.starts_with("c.STRUCT errored: v: ") && !refused.contains("kept in the text"), "{refused}");
}

/// A point of a number is followed by a digit, as for `fprime-seqgen`: `100.` is a syntax error.
#[test]
fn a_number_that_ends_with_its_point_is_a_syntax_error() {
    // The message names the start of the number.
    for (number, column, found) in
        [("100.", 17, '1'), ("-5.", 17, '-'), ("5.e1", 17, '5'), ("[1.5, 2.]", 23, '2'), ("1_0.e+2", 17, '1')]
    {
        let text = format!("R00:00:00 c.F64 {number}\n");
        let refused = groundkit_sequences::compile(&text, "s.seq", &scalars(), 0xFFFF, false);
        assert_eq!(refused, Err(format!("s.seq:1:{column}: syntax error: unexpected {found:?}")), "{number}");
    }
    for (number, bytes) in [(".5", 0.5f64), ("-.5e1", -5.0), ("5.0e1", 50.0), ("100.0", 100.0)] {
        assert_eq!(argument(&format!("c.F64 {number}")), Ok(bytes.to_be_bytes().to_vec()), "{number}");
    }
}
