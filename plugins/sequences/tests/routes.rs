//! The routes of the sequences plugin over a core on the test doubles.

use groundkit_core::serde_json::{json, Value};
use groundkit_core::testing::FakeGds;
use groundkit_core::{Dictionary, Manifest, Plugin, Registry, Routes};

const DICTIONARY: &str = include_str!("../../../tests/data/dictionary.json");
const SEQUENCE: &str = "; two commands\nR00:00:00 T.c.NO_OP\nR00:00:01 T.c.SET ON, 16, \"hi\"\n";

/// The routes the sequences tab uplinks and runs a sequence through: the plugin requires that they exist.
struct OtherRoutes;

impl Plugin for OtherRoutes {
    fn manifest(&self) -> Manifest {
        Manifest { name: "others", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> groundkit_core::Result<()> {
        for prefix in ["files", "commands"] {
            reg.add_routes(Routes { prefix, router: groundkit_core::axum::Router::new() })?;
        }
        Ok(())
    }
}

fn dictionary() -> Dictionary {
    Dictionary::parse("dictionary.json", DICTIONARY).unwrap()
}

/// A core with the sequences plugin, served on a free port: the address of its routes.
async fn serve() -> (FakeGds, String) {
    let gds = FakeGds::start(&[&OtherRoutes, &groundkit_sequences::SequencesPlugin], dictionary()).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1/sequences", listener.local_addr().unwrap());
    let app = groundkit_shell::router(gds.core.clone());
    tokio::spawn(async move { groundkit_core::axum::serve(listener, app).await });
    (gds, api)
}

async fn post(url: String, body: Value) -> (u16, Value) {
    let response = reqwest::Client::new().post(url).json(&body).send().await.unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

#[tokio::test]
async fn compile_gives_the_binary_of_seqgen_or_its_message() {
    let (_gds, api) = serve().await;
    let (status, answer) = post(format!("{api}/compile"), json!({"name": "page.seq", "text": SEQUENCE})).await;
    assert_eq!(status, 200, "{answer}");
    let binary =
        groundkit_sequences::compile(SEQUENCE, "page.seq", &dictionary(), groundkit_sequences::TIMEBASE_ANY, true)
            .unwrap();
    let hex: String = binary.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!((&answer["hex"], &answer["size"]), (&json!(hex), &json!(binary.len())));
    let output = answer["output"].as_str().unwrap();
    assert!(
        output.starts_with(&format!("Sequence is {} bytes with timebase ANY\nCRC: ", binary.len() - 15)),
        "{output}"
    );

    // An error is answered 422, with the path the request named, the line and the command.
    let wrong = json!({"name": "dir/page.seq", "text": "R00:00:00 T.c.NO_OP\nR00:00:01 Not.a.COMMAND\n"});
    let (status, answer) = post(format!("{api}/compile"), wrong).await;
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(status == 422 && message.starts_with("dir/page.seq:2: ") && message.contains("Not.a.COMMAND"), "{answer}");
    assert_eq!(post(format!("{api}/compile"), json!({"name": "page.seq"})).await.0, 400);
}

#[tokio::test]
async fn check_gives_every_error_with_its_line_and_column() {
    let (_gds, api) = serve().await;
    let (status, answer) = post(format!("{api}/check"), json!({"text": SEQUENCE})).await;
    assert_eq!((status, &answer["diagnostics"]), (200, &json!([])));

    let text = "R00:00:00 T.c.NO_OP\nR00:00:01 T.c.SET\n  R00:00:02 T.c.NO_OP 1, 2\n";
    let (_, answer) = post(format!("{api}/check"), json!({"text": text})).await;
    let found: Vec<(u64, u64, &str)> = answer["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["line"].as_u64().unwrap(), d["column"].as_u64().unwrap(), d["message"].as_str().unwrap()))
        .collect();
    assert_eq!(found, [(2, 1, "T.c.SET takes 3 arguments, 0 given"), (3, 3, "T.c.NO_OP takes 0 arguments, 2 given")]);
    // A text that cannot be read has the one error, at the character.
    let (_, answer) = post(format!("{api}/check"), json!({"text": "R00:00:00 T.c.NO_OP\nR00:00:03 ?\n"})).await;
    assert_eq!(answer["diagnostics"], json!([{"line": 2, "column": 11, "message": "syntax error: unexpected '?'"}]));
}

/// A text made to take the stack or the time of the compiler is answered as any other.
#[tokio::test]
async fn deep_nesting_and_long_numbers_are_answered() {
    let (_gds, api) = serve().await;
    let deep = format!("R00:00:00 T.c.SET {}\n", "[".repeat(20_000));
    let (status, answer) = post(format!("{api}/check"), json!({"text": deep})).await;
    let expected = json!([{"line": 1, "column": 147, "message": "syntax error: unexpected '['"}]);
    assert_eq!((status, &answer["diagnostics"]), (200, &expected));
    let (status, answer) = post(format!("{api}/compile"), json!({"name": "page.seq", "text": deep})).await;
    assert_eq!((status, &answer["error"]["message"]), (422, &json!("page.seq:1:147: syntax error: unexpected '['")));

    let long = format!("R00:00:00 T.c.SET ON, {}, \"hi\"\n", "1".repeat(200_000));
    let start = std::time::Instant::now();
    let (status, answer) = post(format!("{api}/check"), json!({"text": long})).await;
    let message = answer["diagnostics"][0]["message"].as_str().unwrap();
    assert!(status == 200 && message.starts_with("T.c.SET errored: "), "{message:.80}");
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?} for one number", start.elapsed());
}

#[test]
fn the_header_has_the_time_base_and_context_of_the_width_of_the_dictionary() {
    let mut json: Value = groundkit_core::serde_json::from_str(DICTIONARY).unwrap();
    let types = json["typeDefinitions"].as_array_mut().unwrap();
    for (name, bits) in [("FwTimeBaseStoreType", 32), ("FwTimeContextStoreType", 16)] {
        let ty = json!({"name": format!("U{bits}"), "kind": "integer", "size": bits, "signed": false});
        types.push(json!({"kind": "alias", "qualifiedName": name, "type": ty, "underlyingType": ty}));
    }
    let wide = Dictionary::parse("wide.json", &json.to_string()).unwrap();
    let text = "R00:00:01 T.c.NO_OP\n";
    let binary = groundkit_sequences::check(text, &wide, 0x0001_0002, false).unwrap();
    // Size, count, time base on four bytes, context (any) on two.
    assert_eq!(binary[8..14], [0, 1, 0, 2, 0, 0xFF]);
    // The same sequence with the default widths differs by those three bytes only.
    let default = groundkit_sequences::check(text, &dictionary(), 2, false).unwrap();
    assert_eq!(default[8..11], [0, 2, 0xFF]);
    assert_eq!(binary[14..binary.len() - 4], default[11..default.len() - 4]);
    // A time base that the default field cannot hold is refused, not cut.
    let errors = groundkit_sequences::check(text, &dictionary(), 0x0001_0002, false).unwrap_err();
    assert_eq!(errors[0].message, "time base 0x10002 does not fit the time base field");
}

#[tokio::test]
async fn a_member_the_body_does_not_have_is_refused() {
    let (_gds, api) = serve().await;
    for (route, body, message) in [
        (
            "compile",
            json!({"text": SEQUENCE, "timebase": 2}),
            "\"timebase\" is not a member of the body, which has \"name\" and \"text\"",
        ),
        (
            "check",
            json!({"text": SEQUENCE, "name": "a.seq"}),
            "\"name\" is not a member of the body, which has \"text\"",
        ),
        ("check", json!("text"), "the body is not an object, which has \"text\""),
    ] {
        let (status, answer) = post(format!("{api}/{route}"), body).await;
        assert_eq!((status, &answer["error"]["message"]), (400, &json!(message)), "{route}");
    }
    let (status, answer) = post(format!("{api}/check?all=true"), json!({"text": SEQUENCE})).await;
    let message = "unknown parameter \"all\"; this route takes no parameter";
    assert_eq!((status, &answer["error"]["message"]), (400, &json!(message)));
}
