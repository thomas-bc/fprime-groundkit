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
