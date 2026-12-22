//! The routes of the logs plugin over a core on the test doubles.

use groundkit_core::serde_json::{json, Value};
use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_core::{KindSpec, Manifest, NewRecord, Plugin, Registry, Result};

/// A record kind of a plugin: a log of its own.
struct Notes;

impl Plugin for Notes {
    fn manifest(&self) -> Manifest {
        Manifest { name: "notes", version: "1", ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec::new("test.note", "Notes of the test"))
    }
}

/// A core with the logs plugin that holds three notes and one unknown packet; the address of its routes.
async fn serve() -> (FakeGds, String) {
    let gds = FakeGds::start(&[&groundkit_logs::LogsPlugin, &Notes], empty_dictionary()).await.unwrap();
    for name in ["one", "two", "three"] {
        gds.core.records.publish(NewRecord::new("test.note", json!({"name": name}))).await.unwrap();
    }
    gds.receive(&[0, 99]).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1/logs", listener.local_addr().unwrap());
    let app = groundkit_shell::router(gds.core.clone());
    tokio::spawn(async move { groundkit_core::axum::serve(listener, app).await });
    (gds, api)
}

async fn get(url: &str) -> (u16, String) {
    let response = reqwest::get(url).await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

/// The names the lines of a JSON answer end with, and its `next`.
fn names(answer: &str) -> (Vec<String>, Value) {
    let answer: Value = groundkit_core::serde_json::from_str(answer).unwrap();
    let name = |line: &Value| line["text"].as_str().unwrap().rsplit(' ').next().unwrap().to_string();
    (answer["lines"].as_array().unwrap().iter().map(name).collect(), answer["next"].clone())
}

#[tokio::test]
async fn there_is_one_log_per_kind_of_a_plugin_and_one_of_the_gds() {
    let (_gds, api) = serve().await;
    let (status, list) = get(&api).await;
    let list: Value = groundkit_core::serde_json::from_str(&list).unwrap();
    let logs: Vec<&str> = list.as_array().unwrap().iter().map(|log| log["name"].as_str().unwrap()).collect();
    assert_eq!((status, logs), (200, vec!["gds", "test.note"]));
    assert_eq!(list[1], json!({"name": "test.note", "description": "Notes of the test", "kinds": ["test.note"]}));
    assert!(list[0]["kinds"].as_array().unwrap().contains(&json!("gds.unknown_packet")));

    let (status, gds_log) = get(&format!("{api}/gds?format=text")).await;
    assert_eq!(status, 200);
    assert!(gds_log.lines().any(|line| line.contains(" gds.unknown_packet")), "{gds_log}");
    assert!(!gds_log.contains("test.note"), "{gds_log}");
}

#[tokio::test]
async fn a_log_is_read_in_pages_as_json_or_as_text() {
    let (_gds, api) = serve().await;
    let (status, all) = get(&format!("{api}/test.note")).await;
    assert_eq!((status, names(&all)), (200, (vec!["one".into(), "two".into(), "three".into()], Value::Null)));

    let (_, first) = get(&format!("{api}/test.note?limit=2")).await;
    let (lines, next) = names(&first);
    assert_eq!(lines, ["one", "two"]);
    let (_, rest) = get(&format!("{api}/test.note?limit=2&after_seq={}", next.as_str().expect("a next page"))).await;
    assert_eq!(names(&rest), (vec!["three".into()], Value::Null));
    // A limit of 0 is one line, not none and not all.
    assert_eq!(names(&get(&format!("{api}/test.note?limit=0")).await.1).0, ["one"]);

    let (status, text) = get(&format!("{api}/test.note?format=text&limit=2")).await;
    let ends: Vec<&str> = text.lines().map(|line| line.rsplit(' ').next().unwrap()).collect();
    assert_eq!((status, ends, text.ends_with('\n')), (200, vec!["one", "two"], true));
}

#[tokio::test]
async fn a_request_that_is_wrong_is_refused_with_what_is_wrong() {
    let (_gds, api) = serve().await;
    for (request, status, message) in [
        ("/nope", 404, "no log named nope"),
        // The kinds of the GDS are one log, not one each.
        ("/gds.unknown_packet", 404, "no log named gds.unknown_packet"),
        ("/test.note?kind=x", 400, "unknown parameter \"kind\"; this route takes: after_seq, format, limit"),
        ("/test.note?limit=many", 400, "limit is not a number"),
        ("/test.note?after_seq=-1", 400, "after_seq is not a number"),
        ("/test.note?format=xml", 400, "unknown format xml"),
    ] {
        let (answered, body) = get(&format!("{api}{request}")).await;
        let body: Value = groundkit_core::serde_json::from_str(&body).unwrap();
        assert_eq!((answered, &body["error"]["message"]), (status, &json!(message)), "{request}");
    }
}

/// The names the lines of a text answer end with.
fn text_names(text: &str) -> Vec<&str> {
    text.lines().map(|line| line.rsplit(' ').next().unwrap()).collect()
}

/// More lines than the largest `limit`: the text answer without one has them all, in order.
#[tokio::test]
async fn a_log_asked_as_text_without_a_limit_is_whole() {
    let (gds, api) = serve().await;
    let more: Vec<String> = (0..10_500).map(|n| format!("n{n}")).collect();
    for name in &more {
        gds.core.records.publish(NewRecord::new("test.note", json!({"name": name}))).await.unwrap();
    }
    // Stored after the notes: they are all stored when it is.
    gds.receive(&[0, 99]).await;

    let whole: Vec<&str> = ["one", "two", "three"].into_iter().chain(more.iter().map(String::as_str)).collect();
    let (status, text) = get(&format!("{api}/test.note?format=text")).await;
    assert_eq!((status, text.lines().count(), text.ends_with('\n')), (200, whole.len(), true));
    assert!(text_names(&text) == whole);

    // `after_seq` is where it starts; `limit` still cuts it, and JSON is still read in pages.
    let (_, first) = get(&format!("{api}/test.note?limit=2")).await;
    let next = names(&first).1.as_str().unwrap().to_string();
    let (_, text) = get(&format!("{api}/test.note?format=text&after_seq={next}")).await;
    assert!(text_names(&text) == whole[2..]);
    let (_, text) = get(&format!("{api}/test.note?format=text&limit=10000")).await;
    assert_eq!(text.lines().count(), 10_000);
    let (_, page) = get(&format!("{api}/test.note")).await;
    assert_eq!((names(&page).0.len(), names(&page).1.is_string()), (1000, true));
}
