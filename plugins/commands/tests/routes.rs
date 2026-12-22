//! The routes of the commands plugin over a core on the test doubles.

use groundkit_core::serde_json::{json, Value};
use groundkit_core::testing::{FakeGds, LengthFraming, Writes};
use groundkit_core::{Dictionary, LinkState, PacketMeta, SendError};

const DICTIONARY: &str = include_str!("../../../tests/data/dictionary.json");

/// A core with the commands plugin, served on a free port: the GDS and the address of its routes.
async fn serve() -> (FakeGds, String) {
    let dictionary = Dictionary::parse("dictionary.json", DICTIONARY).unwrap();
    let gds = FakeGds::start(&[&groundkit_commands::CommandsPlugin], dictionary).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1/commands", listener.local_addr().unwrap());
    let app = groundkit_shell::router(gds.core.clone());
    tokio::spawn(async move { groundkit_core::axum::serve(listener, app).await });
    (gds, api)
}

async fn post(url: &str, client: Option<&str>, body: Value) -> (u16, Value) {
    let mut request = reqwest::Client::new().post(url).json(&body);
    if let Some(client) = client {
        request = request.header("x-groundkit-client", client);
    }
    let response = request.send().await.unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

#[tokio::test]
async fn a_command_posted_is_sent_and_answered_with_the_number_of_its_record() {
    let (gds, api) = serve().await;
    let (status, answer) = post(&api, Some("operator"), json!({"name": "T.c.SET", "args": ["ON", 16, "hi"]})).await;
    assert_eq!(status, 200, "{answer}");
    let packet = vec![0, 0, 0, 0, 1, 1, 1, 0, 16, 0, 2, b'h', b'i'];
    assert_eq!(gds.link.sent(), [LengthFraming::frame(&packet)]);
    let records = gds.records(&["fprime.command"]).await;
    assert_eq!(answer["seq"], records[0].seq.to_string());
    // The record names who sent it: the client of the request, `api` when it does not say.
    assert_eq!((&records[0].body["outcome"], &records[0].body["client"]), (&json!("sent"), &json!("operator")));
    post(&api, None, json!({"name": "T.c.NO_OP"})).await;
    assert_eq!(gds.records(&["fprime.command"]).await[1].body["client"], "api");
}

#[tokio::test]
async fn a_dry_run_gives_the_packet_and_sends_nothing() {
    let (gds, api) = serve().await;
    let (status, answer) = post(&format!("{api}?dry_run=true"), None, json!({"name": "T.c.NO_OP"})).await;
    assert_eq!((status, &answer["dry_run"], &answer["packet"]), (200, &json!(true), &json!("AAAAAAEA")));
    assert_eq!(answer["command"]["name"], "T.c.NO_OP");
    assert!(gds.link.sent().is_empty() && gds.records(&["fprime.command"]).await.is_empty());
}

/// A misspelt `dry_run` must not turn a check into a send.
#[tokio::test]
async fn a_parameter_that_does_not_exist_is_refused_and_sends_nothing() {
    let (gds, api) = serve().await;
    for query in ["dry-run=true", "dryrun=true", "DRY_RUN=true"] {
        let (status, answer) = post(&format!("{api}?{query}"), None, json!({"name": "T.c.NO_OP"})).await;
        assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{query}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.ends_with("; this route takes: deadline, dry_run"), "{message}");
    }
    assert!(gds.link.sent().is_empty() && gds.records(&["fprime.command"]).await.is_empty());
}

/// Nor must a `dry_run` or a misspelt `args` in the body: neither is ignored.
#[tokio::test]
async fn a_member_of_the_body_that_does_not_exist_is_refused_by_name_and_sends_nothing() {
    let (gds, api) = serve().await;
    let (status, answer) =
        post(&api, None, json!({"name": "T.c.SET", "args": ["ON", 16, "hi"], "dry_run": true})).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{answer}");
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(message.contains("\"dry_run\"") && message.contains("?dry_run=true"), "{message}");
    let (status, answer) = post(&api, None, json!({"name": "T.c.NO_OP", "arguments": [1]})).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("\"arguments\""), "{answer}");
    let (status, answer) = post(&format!("{api}?dry_run=true"), None, json!({"name": "T.c.NO_OP", "arg": []})).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{answer}");
    assert!(gds.link.sent().is_empty() && gds.records(&["fprime.command"]).await.is_empty());
}

/// A member written twice would be sent with its last value, and the first dropped unseen.
#[tokio::test]
async fn a_member_of_the_body_written_twice_is_refused_by_name_and_sends_nothing() {
    let (gds, api) = serve().await;
    let dry_run = format!("{api}?dry_run=true");
    for (url, body, member) in [
        (&api, r#"{"name": "T.c.NO_OP", "name": "T.c.SET", "args": ["ON", 16, "hi"]}"#, "name"),
        (&api, r#"{"name": "T.c.SET", "args": ["OFF", 1, "no"], "args": ["ON", 16, "hi"]}"#, "args"),
        (&api, r#"{"name": "T.c.SET", "args": {"mode": "ON", "level": 1, "label": "hi", "level": 16}}"#, "level"),
        (&api, r#"{"name": "T.c.SET", "args": [{"deep": [{"twice": 1, "twice": 2}]}, 16, "hi"]}"#, "twice"),
        (&dry_run, r#"{"name": "T.c.NO_OP", "name": "T.c.SET", "args": ["ON", 16, "hi"]}"#, "name"),
    ] {
        let request = reqwest::Client::new().post(url).header("content-type", "application/json").body(body);
        let response = request.send().await.unwrap();
        let (status, answer) = (response.status().as_u16(), response.json::<Value>().await.unwrap());
        assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{body}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains(&format!("\"{member}\" is given twice")), "{body}: {message}");
    }
    assert!(gds.link.sent().is_empty() && gds.records(&["fprime.command"]).await.is_empty());
}

#[tokio::test]
async fn a_command_that_is_wrong_is_refused_with_its_reason_and_recorded() {
    let (gds, api) = serve().await;
    for (request, reason) in [
        (json!({"name": "T.c.NOPE"}), "unknown command T.c.NOPE"),
        (json!({"name": "T.c.NO_OP", "args": [1]}), "T.c.NO_OP takes 0 arguments, 1 given"),
        // A JSON Boolean is not the number 1.
        (json!({"name": "T.c.SET", "args": ["ON", true, "hi"]}), "argument level: true is not an integer (U16)"),
    ] {
        let (status, answer) = post(&api, None, request).await;
        assert_eq!((status, &answer["error"]["message"]), (422, &json!(reason)), "{answer}");
    }
    assert!(gds.link.sent().is_empty());
    let records = gds.records(&["fprime.command"]).await;
    assert!(records.len() == 3 && records.iter().all(|r| r.body["outcome"] == "rejected"));
}

#[tokio::test]
async fn the_definitions_are_the_commands_of_the_dictionary() {
    let (_gds, api) = serve().await;
    let listed: Value = reqwest::get(format!("{api}/definitions")).await.unwrap().json().await.unwrap();
    let set = listed.as_array().unwrap().iter().find(|c| c["name"] == "T.c.SET").expect("T.c.SET is listed");
    assert_eq!((&set["opcode"], &set["args"]), (&json!(257), &json!(["mode", "level", "label"])));
}

/// A command asked now must not go out later: one that waits behind another write on the link is dropped.
#[tokio::test]
async fn a_command_not_written_within_its_deadline_is_refused_recorded_and_never_sent() {
    let (gds, api) = serve().await;
    gds.link.set_writes(Writes::Stall);
    let stalled = tokio::spawn({
        let uplink = gds.core.uplink.clone();
        async move { uplink.send_packet(&[9], &PacketMeta::default(), "test", false).await }
    });
    // The stalled write holds the link from its first poll, on the one thread of this test.
    tokio::task::yield_now().await;
    let (status, answer) = post(&format!("{api}?deadline=0.05"), None, json!({"name": "T.c.NO_OP"})).await;
    assert_eq!((status, &answer["error"]["code"]), (504, &json!("not_sent_in_time")), "{answer}");
    assert_eq!(answer["error"]["message"], "not written to the link within 0.05 s of the request");
    // The stalled write fails at its time limit and the link connects again: what was refused does not follow.
    gds.link.set_writes(Writes::Accept);
    assert_eq!(stalled.await.unwrap(), Err(SendError::Failed("write timed out".into())));
    gds.wait_for_link(LinkState::Connected).await;
    let (status, answer) = post(&api, None, json!({"name": "T.c.SET", "args": ["ON", 16, "hi"]})).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(gds.link.sent().len(), 1, "the command refused was sent later");
    let records = gds.records(&["fprime.command"]).await;
    assert_eq!(
        (&records[0].body["outcome"], &records[0].body["reason"]),
        (&json!("rejected"), &json!("not written to the link within 0.05 s of the request"))
    );
    assert_eq!(records[1].body["outcome"], "sent");
}

#[tokio::test]
async fn a_deadline_is_at_most_the_default_and_more_than_nothing() {
    let (gds, api) = serve().await;
    for deadline in ["10.5", "0", "-1", "soon", "NaN", "inf"] {
        let (status, answer) = post(&format!("{api}?deadline={deadline}"), None, json!({"name": "T.c.NO_OP"})).await;
        assert_eq!((status, &answer["error"]["code"]), (400, &json!("bad_request")), "{deadline}: {answer}");
    }
    let (status, _) = post(&format!("{api}?deadline=99&dry_run=true"), None, json!({"name": "T.c.NO_OP"})).await;
    assert_eq!(status, 400);
    assert!(gds.link.sent().is_empty() && gds.records(&["fprime.command"]).await.is_empty());
    let (status, answer) = post(&format!("{api}?deadline=10"), None, json!({"name": "T.c.NO_OP"})).await;
    assert_eq!(status, 200, "{answer}");
}
