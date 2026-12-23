//! The HTTP and WebSocket API over a core running on the test doubles.

use futures_util::StreamExt;
use groundkit_core::axum::routing::get;
use groundkit_core::serde_json::{json, Value};
use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_core::*;
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message;

const FILES: &[(&str, &[u8])] = &[("tab.js", b"export default {};")];

struct Decode;

impl Decoder for Decode {
    fn matches(&self) -> PacketMatch {
        PacketMatch::default()
    }
    fn decode(&self, packet: &[u8], _: &PacketMeta, _: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        let body = json!({"level": packet[0], "big": u64::MAX.to_string(), "nan": "NaN"});
        let raw = groundkit_core::bytes::Bytes::copy_from_slice(packet);
        Ok(vec![NewRecord { id: Some(packet[0] as u32), raw, ..NewRecord::new("t.sample", body) }])
    }
}

struct TestPlugin;

impl Plugin for TestPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "test", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec {
            fields: &[FieldSpec { name: "level", pointer: "/level", ty: FieldType::Number }],
            ..KindSpec::new("t.sample", "a sample")
        })?;
        reg.add_decoder(Arc::new(|_| Ok(Box::new(Decode))))?;
        reg.add_tab(UiBundle { tab_id: "test", title: Some("Test"), order: 1, module: "tab.js", files: FILES })?;
        let router = axum::Router::new()
            .route("/hello", get(|| async { "hello" }))
            .route("/panic", get(broken).post(|_: String| async { "posted" }))
            .route("/item/{name}", get(|| async { "item" }).post(|| async { "posted" }));
        reg.add_routes(Routes { prefix: "test", router })?;
        reg.add_query(axum::http::Method::GET, "/test/item/{name}", &["color", "size"])
    }
}

async fn broken() -> &'static str {
    panic!("route bug")
}

struct Server {
    gds: FakeGds,
    address: String,
    http: reqwest::Client,
}

impl Server {
    async fn start() -> Server {
        Server::within(Default::default()).await
    }

    async fn within(limits: groundkit_shell::Limits) -> Server {
        let gds = FakeGds::start(&[&TestPlugin], empty_dictionary()).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(groundkit_shell::serve(gds.core.clone(), listener, limits, std::future::pending()));
        Server { gds, address, http: reqwest::Client::new() }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = self.http.get(format!("http://{}{path}", self.address)).send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let response = self.http.post(format!("http://{}{path}", self.address)).json(&body).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
    }
}

fn seqs(page: &Value) -> Vec<&str> {
    page["records"].as_array().unwrap().iter().map(|r| r["seq"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn records_are_served_in_pages_with_the_api_encoding() {
    let server = Server::start().await;
    for level in 1..=5 {
        server.gds.receive(&[level]).await;
    }
    let (status, page) = server.get("/api/v1/records?kind=t.sample&limit=2").await;
    assert_eq!((status, seqs(&page)), (200, vec!["2", "3"]));
    assert_eq!(page["next"], "3");
    let (_, rest) = server.get("/api/v1/records?after_seq=3&limit=10").await;
    assert_eq!((seqs(&rest), &rest["next"]), (vec!["4", "5", "6"], &Value::Null));

    // API-4: 64-bit integers and non-finite floats as text, bytes as base64, UTC time.
    let record = &page["records"][0];
    assert_eq!(record["kind"], "t.sample");
    assert_eq!(record["body"], json!({"level": 1, "big": "18446744073709551615", "nan": "NaN"}));
    assert_eq!(record["raw"], "AQ==");
    let time = record["ground_time"].as_str().unwrap();
    assert!(time.len() == 27 && time.ends_with('Z') && time.as_bytes()[19] == b'.', "{time}");

    let (_, filtered) = server.get("/api/v1/records?filter=level:ge:4&id=4,5").await;
    assert_eq!(seqs(&filtered), ["5", "6"]);
    server.gds.receive(&[5]).await;
    let (_, latest) = server.get("/api/v1/records/latest?kind=t.sample").await;
    assert_eq!(seqs(&latest), ["2", "3", "4", "5", "7"]);
    assert_eq!(server.get("/api/v1/cursor").await.1, json!({"seq": "7", "run": 1}));
}

struct Stalled(Arc<groundkit_core::testing::FaultyStorage>);

impl Plugin for Stalled {
    fn manifest(&self) -> Manifest {
        Manifest { name: "stalled", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_storage("stalled", self.0.clone())
    }
}

/// `/cursor` gave the last number broadcast: a record that had its number and was not stored yet (the
/// command a client had just sent) was after it, and `files list --wait` read the commands without it.
#[tokio::test]
async fn the_cursor_is_the_last_number_given_also_before_the_storage_has_the_record() {
    let storage = Arc::new(groundkit_core::testing::FaultyStorage::default());
    let config = Config { storage: "stalled".into(), ..FakeGds::config() };
    let gds = FakeGds::start_with(&[&TestPlugin, &Stalled(storage.clone())], empty_dictionary(), config).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(groundkit_shell::serve(gds.core.clone(), listener, Default::default(), std::future::pending()));
    let server = Server { gds, address, http: reqwest::Client::new() };
    server.gds.core.records.flush().await;
    storage.set(groundkit_core::testing::Fault::Hang);
    let seq = server.gds.core.records.publish_uplink(NewRecord::new("t.sample", json!({"level": 1}))).unwrap();
    assert_eq!(server.get("/api/v1/cursor").await.1["seq"], seq.to_string());
    storage.set(groundkit_core::testing::Fault::None);
}

#[tokio::test]
async fn malformed_requests_get_a_json_4xx() {
    let server = Server::start().await;
    for path in [
        "/api/v1/records?limit=many",
        "/api/v1/records?limit=0",
        "/api/v1/records?kind=nope",
        "/api/v1/records?color=red",
        "/api/v1/records?filter=level",
        "/api/v1/records?filter=level:like:1",
        "/api/v1/records?filter=nope:eq:1",
        "/api/v1/stream?kind=nope",
        "/api/v1/stream?limit=1",
    ] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 400, "{path}");
        assert_eq!(body["error"]["code"], "bad_request", "{path}");
        assert!(body["error"]["message"].is_string());
    }
    assert_eq!(server.get("/api/v1/nope").await.1["error"]["code"], "not_found");
    assert_eq!(server.get("/api/v1/dictionary?run=9").await.0, 404);
    assert_eq!(server.post("/api/v1/link", json!({})).await.0, 400);
    assert_eq!(server.post("/api/v1/raw", json!({"data": "***"})).await.0, 400);
    // A body over the limit is refused before the plugin sees it.
    let big = json!("x".repeat(2 * 1024 * 1024));
    assert_eq!(server.post("/api/v1/test/panic", big).await.0, 413);
}

#[tokio::test]
async fn version_status_kinds_runs_and_dictionary_are_served() {
    let server = Server::start().await;
    let (_, version) = server.get("/api/v1/version").await;
    assert_eq!(version["api"], 1);
    assert!(version["plugins"].as_array().unwrap().contains(&json!({"name": "test", "version": "1"})));
    let (_, status) = server.get("/api/v1/status").await;
    assert_eq!((&status["link"]["state"], &status["storage"]["state"]), (&json!("connected"), &json!("ok")));
    let (_, kinds) = server.get("/api/v1/kinds").await;
    let ids: Vec<_> = kinds.as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"t.sample") && ids.contains(&"gk.plugin_fault"));
    let (_, runs) = server.get("/api/v1/runs").await;
    assert_eq!(runs[0]["run"], 1);
    assert_eq!((&status["run"], &status["started"]), (&runs[0]["run"], &runs[0]["started"]));
    assert_eq!(server.get("/api/v1/dictionary").await.1["commands"], json!([]));
}

#[tokio::test]
async fn a_request_that_names_another_run_as_the_live_one_is_refused() {
    let server = Server::start().await;
    let post = |run: &'static str| {
        let request = server.http.post(format!("http://{}/api/v1/link", server.address));
        request.header("x-groundkit-run", run).json(&json!({"enabled": false})).send()
    };
    let refused = post("2").await.unwrap();
    assert_eq!(refused.status().as_u16(), 409);
    assert_eq!(refused.json::<Value>().await.unwrap()["error"]["code"], "run_changed");
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
    assert_eq!(post("1").await.unwrap().status().as_u16(), 200);
    server.gds.wait_for_link(groundkit_core::LinkState::Disabled).await;
}

/// A GDS without `--database` writes run 1 at every start: a client that also names the time the run it
/// takes for the live one started is refused by the GDS started next, whose run has the same number.
#[tokio::test]
async fn a_request_that_names_another_start_of_the_live_run_is_refused() {
    let server = Server::start().await;
    let started = server.get("/api/v1/status").await.1["started"].as_str().unwrap().to_owned();
    let post = |started: String| {
        let request = server.http.post(format!("http://{}/api/v1/link", server.address));
        request
            .header("x-groundkit-run", "1")
            .header("x-groundkit-started", started)
            .json(&json!({"enabled": false}))
            .send()
    };
    for other in ["2020-01-01T00:00:00.000Z".to_owned(), String::new(), format!("{started}0")] {
        let refused = post(other).await.unwrap();
        assert_eq!(refused.status().as_u16(), 409);
        let error = refused.json::<Value>().await.unwrap();
        assert_eq!(error["error"]["code"], "run_changed", "{error}");
        assert!(error["error"]["message"].as_str().unwrap().contains(&started), "{error}");
    }
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
    assert_eq!(post(started).await.unwrap().status().as_u16(), 200);
    server.gds.wait_for_link(groundkit_core::LinkState::Disabled).await;
}

/// A run named with bytes that are not text is not the live run either: refused, not taken for no header.
#[tokio::test]
async fn a_run_header_that_is_not_text_is_refused_as_another_run() {
    let server = Server::start().await;
    let run = reqwest::header::HeaderValue::from_bytes(b"\xff1").unwrap();
    let request = server.http.post(format!("http://{}/api/v1/link", server.address));
    let refused = request.header("x-groundkit-run", run).json(&json!({"enabled": false})).send().await.unwrap();
    assert_eq!(refused.status().as_u16(), 409);
    let error = refused.json::<Value>().await.unwrap();
    assert_eq!(error["error"]["code"], "run_changed", "{error}");
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
}

#[tokio::test]
async fn the_link_is_switched_and_raw_bytes_are_sent() {
    let server = Server::start().await;
    assert_eq!(server.post("/api/v1/raw", json!({"data": "AQI="})).await, (200, json!({"sent": 2, "seq": "2"})));
    assert_eq!(server.gds.link.sent(), [vec![0, 2, 1, 2]]);
    assert_eq!(server.post("/api/v1/link", json!({"enabled": false})).await.0, 200);
    server.gds.wait_for_link(groundkit_core::LinkState::Disabled).await;
    let (status, body) = server.post("/api/v1/raw", json!({"data": "AQI="})).await;
    assert_eq!((status, body["error"]["code"].as_str()), (503, Some("link_down")));
    // Both sends are recorded, the accepted one with the packet (SEC-5).
    let (_, page) = server.get("/api/v1/records?kind=raw.sent").await;
    let sent = &page["records"];
    assert_eq!(sent[0]["body"], json!({"length": 2, "client": "api", "outcome": "sent"}));
    assert_eq!(sent[0]["raw"], "AQI=");
    assert_eq!(sent[1]["body"]["outcome"], "rejected");
    // `in` and `prefix` filter operators.
    let (_, page) = server.get("/api/v1/records?kind=raw.sent&filter=outcome:in:failed,rejected").await;
    assert_eq!(page["records"].as_array().unwrap().len(), 1);
    let (_, page) = server.get("/api/v1/records?kind=raw.sent&filter=outcome:prefix:se").await;
    assert_eq!(page["records"].as_array().unwrap().len(), 1);
    server.post("/api/v1/link", json!({"enabled": true})).await;
    server.gds.wait_for_link(groundkit_core::LinkState::Connected).await;
}

#[tokio::test]
async fn the_stream_replays_from_a_sequence_number_then_continues_live() {
    let server = Server::start().await;
    for level in 1..=3 {
        server.gds.receive(&[level]).await;
    }
    let url = format!("ws://{}/api/v1/stream?kind=t.sample&after_seq=2", server.address);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut seqs = Vec::new();
    while seqs.len() < 2 {
        seqs.push(next_seq(&mut socket).await);
    }
    assert_eq!(seqs, ["3", "4"]);
    // The replay has ended: told once, with the last sequence number sent.
    let Message::Text(text) = socket.next().await.unwrap().unwrap() else { panic!("not text") };
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({"type": "live", "seq": "4"}));
    server.gds.receive(&[4]).await;
    server.gds.receive(&[5]).await;
    assert_eq!((next_seq(&mut socket).await, next_seq(&mut socket).await), ("5".into(), "6".into()));
}

/// A client that kept a sequence number of another database must not wait in silence for the
/// numbers to reach it.
#[tokio::test]
async fn a_stream_asked_to_start_after_a_record_not_yet_given_starts_at_the_last_one() {
    let server = Server::start().await;
    server.gds.receive(&[1]).await;
    let url = format!("ws://{}/api/v1/stream?kind=t.sample&after_seq=1000000", server.address);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let Message::Text(text) = socket.next().await.unwrap().unwrap() else { panic!("not text") };
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({"type": "live", "seq": "2"}));
    server.gds.receive(&[2]).await;
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), next_seq(&mut socket)).await;
    assert_eq!(next.expect("no record on the stream"), "3");
}

/// A stream without `after_seq` has every record made once its client is answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_live_stream_has_the_record_made_as_soon_as_it_is_open() {
    use std::io::{Read, Write};
    let server = Server::start().await;
    let ask = format!(
        "GET /api/v1/stream?kind=t.sample HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n",
        server.address
    );
    for _ in 0..2000 {
        // A blocking socket: the record is made on this thread the moment the answer is read.
        let mut socket = std::net::TcpStream::connect(&server.address).unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        socket.write_all(ask.as_bytes()).unwrap();
        let (mut read, mut byte) = (Vec::new(), [0]);
        while !read.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).unwrap();
            read.push(byte[0]);
        }
        server.gds.core.records.publish(NewRecord::new("t.sample", json!({}))).await.unwrap();
        while !String::from_utf8_lossy(&read).contains(r#""type":"record""#) {
            socket.read_exact(&mut byte).expect("no record on the stream");
            read.push(byte[0]);
        }
    }
}

/// The sequence number of the next record on the stream.
async fn next_seq<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> String
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        if let Message::Text(text) = socket.next().await.expect("stream closed").expect("stream failed") {
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["type"], "record");
            return value["record"]["seq"].as_str().unwrap().to_string();
        }
    }
}
struct Tab(&'static str, &'static str, u32);

impl Plugin for Tab {
    fn manifest(&self) -> Manifest {
        Manifest { name: self.0, version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_tab(UiBundle { tab_id: self.1, title: Some("T"), order: self.2, module: "tab.js", files: FILES })
    }
}

#[tokio::test]
async fn tabs_are_listed_by_their_order_and_the_configuration_can_move_one() {
    let plugins: [&dyn Plugin; 3] = [&Tab("p1", "late", 30), &Tab("p2", "early", 10), &Tab("p3", "middle", 20)];
    let ids = |config: Config| async {
        let gds = FakeGds::start_with(&plugins, empty_dictionary(), config).await.unwrap();
        let tabs = groundkit_shell::router(gds.core.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, tabs).await });
        let listed: Value = reqwest::get(format!("http://{address}/ui/tabs")).await.unwrap().json().await.unwrap();
        listed.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(ids(FakeGds::config()).await, ["early", "middle", "late"]);
    let mut config = FakeGds::config();
    config.tab_order.insert("late".into(), 15);
    assert_eq!(ids(config).await, ["early", "late", "middle"]);
}

#[tokio::test]
async fn plugin_routes_tabs_and_the_page_shell_are_served() {
    let server = Server::start().await;
    let text = |path: &str| {
        let url = format!("http://{}{path}", server.address);
        async move {
            let response = reqwest::get(url).await.unwrap();
            let headers = response.headers().clone();
            (response.status().as_u16(), headers, response.text().await.unwrap())
        }
    };
    assert_eq!(text("/api/v1/test/hello").await.2, "hello");
    let (_, tabs) = server.get("/ui/tabs").await;
    assert_eq!(tabs, json!([{"id": "test", "title": "Test", "module": "/ui/plugins/test/tab.js"}]));
    let (status, headers, module) = text("/ui/plugins/test/tab.js").await;
    assert_eq!((status, module.as_str()), (200, "export default {};"));
    assert!(headers["content-type"].to_str().unwrap().starts_with("text/javascript"));
    assert_eq!(text("/ui/plugins/test/nope.js").await.0, 404);
    let (status, headers, page) = text("/").await;
    assert!(status == 200 && page.contains("/ui/shell.js"));
    assert_eq!(headers["content-security-policy"], "default-src 'self'; connect-src 'self'; frame-ancestors 'none'");
    assert!(text("/ui/shell.js").await.2.contains("/ui/tabs"));
    // A browser asks for this by itself: a 404 would be an error in the console of every first visit.
    assert_eq!(text("/favicon.ico").await.0, 204);
}

#[tokio::test]
async fn a_panicking_route_answers_500_and_the_server_keeps_running() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/v1/test/panic").await;
    assert_eq!((status, body["error"]["code"].as_str()), (500, Some("plugin_fault")));
    let (_, faults) = server.get("/api/v1/records?kind=gk.plugin_fault").await;
    assert_eq!(faults["records"][0]["body"], json!({"plugin": "test", "message": "route bug"}));
    // Counted by kind like a record decoded from the link, though no packet made it.
    assert_eq!(server.get("/api/v1/status").await.1["counters"]["kind.gk.plugin_fault"], 1);
    let (_, status) = server.get("/api/v1/status").await;
    assert_eq!(status["plugins"]["test"]["fault"], "route bug");
    assert_eq!(server.get("/api/v1/cursor").await.0, 200);
}

#[tokio::test]
async fn errors_answered_by_the_framework_are_json_too() {
    let server = Server::start().await;
    let url = |path: &str| format!("http://{}{path}", server.address);
    let check = |response: reqwest::Response, status: u16, code: &'static str| async move {
        assert_eq!(response.status().as_u16(), status);
        let body: Value = response.json().await.expect("a JSON body");
        assert_eq!(body["error"]["code"], code);
        assert!(!body["error"]["message"].as_str().unwrap().is_empty());
    };
    let post = || server.http.post(url("/api/v1/link"));
    // A body that is not JSON, a body of the wrong type, a wrong method, a body too large.
    let invalid = post().header("content-type", "application/json").body("{not json");
    check(invalid.send().await.unwrap(), 400, "bad_request").await;
    check(post().body("enabled=false").send().await.unwrap(), 415, "unsupported_media_type").await;
    check(server.http.get(url("/api/v1/link")).send().await.unwrap(), 405, "method_not_allowed").await;
    check(server.http.delete(url("/api/v1/records")).send().await.unwrap(), 405, "method_not_allowed").await;
    let big = post().json(&json!({"enabled": "x".repeat(2 * 1024 * 1024)}));
    check(big.send().await.unwrap(), 413, "payload_too_large").await;
    check(server.http.get(url("/api/v1/records?after_seq=-1")).send().await.unwrap(), 400, "bad_request").await;
}

#[tokio::test]
async fn a_failed_write_is_502_and_a_packet_too_large_for_the_frame_is_422() {
    let server = Server::start().await;
    server.gds.link.set_writes(groundkit_core::testing::Writes::Fail);
    let (status, body) = server.post("/api/v1/raw", json!({"data": "AQI="})).await;
    assert_eq!((status, &body["error"]["code"]), (502, &json!("send_failed")));
    let (_, page) = server.get("/api/v1/records?kind=raw.sent").await;
    assert_eq!(page["records"][0]["body"]["outcome"], "failed");

    // Refused by the framing layer: nothing is written, the link stays up.
    server.gds.link.set_writes(groundkit_core::testing::Writes::Accept);
    server.gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, vec![0u8; 70_000]);
    let (status, body) = server.post("/api/v1/raw", json!({"data": data})).await;
    assert_eq!((status, &body["error"]["code"]), (422, &json!("invalid")));
    assert_eq!(body["error"]["message"], "packet of 70000 bytes does not fit the frame");
    let (_, page) = server.get("/api/v1/records?kind=raw.sent").await;
    assert_eq!(page["records"][1]["body"]["outcome"], "rejected");
    assert!(server.gds.link.sent().is_empty());
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
}

#[tokio::test]
async fn records_are_selected_by_sequence_time_run_and_repeated_kind() {
    let server = Server::start().await;
    for level in 1..=4 {
        server.gds.receive(&[level]).await;
    }
    let get = |query: &str| {
        let path = format!("/api/v1/records?{query}");
        let server = &server;
        async move {
            let (status, page) = server.get(&path).await;
            assert_eq!(status, 200, "{path}");
            page["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["seq"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(get("kind=t.sample&before_seq=4").await, ["2", "3"]);
    assert_eq!(get("kind=t.sample&kind=gk.status&limit=2").await, ["1", "2"]);
    assert_eq!(get("kind=t.sample&run=1&after_seq=4").await, ["5"]);
    assert_eq!(get("kind=t.sample&run=2").await, [] as [&str; 0]);
    // Ground time in microseconds: from inclusive, to exclusive.
    let now = groundkit_core::Timestamp::now().0;
    assert_eq!(get(&format!("kind=t.sample&from={}&to={}", now - 60_000_000, now + 1)).await.len(), 4);
    assert_eq!(get(&format!("kind=t.sample&from={}", now + 1)).await.len(), 0);
    assert_eq!(get(&format!("kind=t.sample&to={}", now - 60_000_000)).await.len(), 0);
    assert_eq!(get("kind=t.sample&text=zzz").await, [] as [&str; 0]);
}

#[tokio::test]
async fn the_stream_refuses_another_origin() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let server = Server::start().await;
    let connect = |origin: String| {
        let mut request = format!("ws://{}/api/v1/stream", server.address).into_client_request().unwrap();
        request.headers_mut().insert("origin", origin.parse().unwrap());
        tokio_tungstenite::connect_async(request)
    };
    let refused = connect("http://evil.example".into()).await.unwrap_err();
    let tokio_tungstenite::tungstenite::Error::Http(response) = refused else { panic!("{refused:?}") };
    assert_eq!(response.status().as_u16(), 403);
    assert!(connect(format!("http://{}", server.address)).await.is_ok());
}

/// Publish `total` records of 2 kB while the client of `socket` does not read, and does not for
/// `idle` more (what the client does, not a wait for the server), then read to the end of the
/// connection: (records received, last message).
async fn flood(server: &Server, total: usize, idle: std::time::Duration) -> (usize, Value) {
    let url = format!("ws://{}/api/v1/stream?kind=t.sample", server.address);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let pad = "x".repeat(2000);
    for _ in 0..total {
        server.gds.core.records.publish(NewRecord::new("t.sample", json!({"pad": pad}))).await.unwrap();
    }
    tokio::time::sleep(idle).await;
    let mut received = 0;
    let mut last = Value::Null;
    let mut last_record = String::new();
    let drain = async {
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Text(text) = message {
                last = groundkit_core::serde_json::from_str(&text).unwrap();
                if last["type"] == "record" {
                    received += 1;
                    last_record = last["record"]["seq"].as_str().unwrap().to_string();
                    last = json!({"type": "record"});
                }
            }
        }
    };
    let ended = tokio::time::timeout(std::time::Duration::from_secs(60), drain).await;
    assert!(ended.is_ok(), "the connection does not end: {received} records, last {last}");
    if last["type"] == "lagged" {
        assert_eq!(last["last_seq"], last_record.as_str());
    }
    (received, last)
}

#[tokio::test]
async fn a_slow_stream_client_is_told_it_lagged_and_one_that_does_not_read_is_dropped() {
    // More records than a subscriber may be behind, far more than the socket holds.
    // (The queue of a subscriber holds 16,384: the next power of two above 10,000.)
    let total = 40_000;
    let server = Server::start().await;
    // A client that reads again in time gets what was queued, then `lagged` with the
    // last sequence number it was sent, then the close (API-6).
    let (received, last) = flood(&server, total, std::time::Duration::ZERO).await;
    assert!(received > 0 && received < total, "{received} records");
    assert_eq!(last["type"], "lagged", "{last}");

    // A client that does not read within the time-out is closed without the message.
    let stream_send = std::time::Duration::from_millis(200);
    let server = Server::within(groundkit_shell::Limits { stream_send, ..Default::default() }).await;
    // Fewer records than the subscriber queue, so the send time-out is what ends it.
    let total = 12_000;
    // The client stays idle for several time-outs: longer only makes the drop more certain.
    let (received, last) = flood(&server, total, std::time::Duration::from_millis(1500)).await;
    assert!(received < total, "{received} records");
    assert_eq!(last["type"], "record", "{last}");
}

/// The stream takes no input: a message of its client closes it, and one too large to be a
/// control frame is not read into memory first. A ping is answered and leaves the stream open.
#[tokio::test]
async fn the_stream_is_closed_by_a_message_of_its_client_and_answers_a_ping() {
    use futures_util::SinkExt;
    let server = Server::start().await;
    let url = format!("ws://{}/api/v1/stream?kind=t.sample", server.address);
    let limit = std::time::Duration::from_secs(20);
    // What the server sends that is not a message of the stream; `None` when the connection ends without it.
    async fn answer<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> Option<Message>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(_))) => continue,
                Some(Ok(other)) => return Some(other),
                Some(Err(_)) | None => return None,
            }
        }
    }

    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    // Refused while it is sent, or at the next read.
    let _ = socket.send(Message::Binary(vec![0u8; 8 * 1024 * 1024].into())).await;
    let ended = tokio::time::timeout(limit, answer(&mut socket)).await;
    let ended = ended.expect("8 MiB of input were read and the stream is still open");
    // It is not read to be refused: the connection ends without the close frame a message that is read gets.
    assert!(ended.is_none(), "{ended:?}");

    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    socket.send(Message::Text("more".into())).await.unwrap();
    let closed = tokio::time::timeout(limit, answer(&mut socket)).await.expect("the stream is still open");
    let Some(Message::Close(Some(close))) = closed else { panic!("{closed:?}") };
    assert!(close.reason.contains("takes no input"), "{close:?}");

    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    socket.send(Message::Ping(b"alive".as_slice().into())).await.unwrap();
    let pong = tokio::time::timeout(limit, answer(&mut socket)).await.expect("no answer to the ping");
    assert!(matches!(&pong, Some(Message::Pong(data)) if data.as_ref() == b"alive"), "{pong:?}");
    server.gds.receive(&[1]).await;
    assert_eq!(tokio::time::timeout(limit, next_seq(&mut socket)).await.expect("the stream ended"), "2");
}

/// `Limits::read` ends a client that stops sending; it ends one that stops reading its answer too,
/// and its place among the connections is given to the next.
#[tokio::test]
async fn a_client_that_stops_reading_its_answer_is_closed_and_leaves_its_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let read = std::time::Duration::from_millis(300);
    let server = Server::within(groundkit_shell::Limits { read, connections: 1, ..Default::default() }).await;
    // 40 MB of answer: more than the buffers of the two sockets hold.
    let pad = "x".repeat(4000);
    for _ in 0..10_000 {
        server.gds.core.records.publish(NewRecord::new("t.sample", json!({"pad": pad}))).await.unwrap();
    }
    let mut stalled = tokio::net::TcpStream::connect(&server.address).await.unwrap();
    stalled.write_all(b"GET /api/v1/records?limit=10000 HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let mut first = [0u8; 12];
    stalled.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    // It reads nothing more and stays open: the only connection is its own until the server closes it.
    let next = server.http.get(format!("http://{}/api/v1/version", server.address)).send();
    let answered = tokio::time::timeout(std::time::Duration::from_secs(20), next).await;
    assert_eq!(answered.expect("the stalled client holds the connection").unwrap().status(), 200);
    drop(stalled);
    // A client that reads its answer has the whole of it.
    let (status, whole) = server.get("/api/v1/records?limit=10000").await;
    assert_eq!((status, whole["records"].as_array().map(Vec::len)), (200, Some(10_000)));
}

impl Server {
    /// The status of `GET path` asked of this server under the name `host`.
    async fn get_as(&self, path: &str, host: &str) -> u16 {
        let request = self.http.get(format!("http://{}{path}", self.address)).header("host", host);
        request.send().await.unwrap().status().as_u16()
    }

    /// The status of `POST path` sent by the page at `origin`, or by a client that is no browser.
    async fn post_from(&self, path: &str, origin: Option<&str>, body: Value) -> u16 {
        let request = self.http.post(format!("http://{}{path}", self.address)).json(&body);
        let request = origin.into_iter().fold(request, |request, origin| request.header("origin", origin));
        request.send().await.unwrap().status().as_u16()
    }
}

#[tokio::test]
async fn a_request_for_a_host_that_is_not_this_server_is_refused() {
    let server = Server::start().await;
    let port = server.address.rsplit_once(':').unwrap().1;
    // A name that resolves to this machine without being its name: DNS rebinding.
    for path in ["/api/v1/status", "/", "/api/v1/test/hello"] {
        assert_eq!(server.get_as(path, &format!("rebound.example:{port}")).await, 403, "{path}");
        assert_eq!(server.get_as(path, "192.0.2.7").await, 403, "{path}");
    }
    // What is not `name` or `name:port` is no name of this server, whatever it begins with.
    let between = format!("[::1]x:{port}");
    for host in [format!("127.0.0.1:{port}@evil.example"), "localhost:".into(), "localhost:80x".into(), between] {
        assert_eq!(server.get_as("/api/v1/status", &host).await, 403, "{host}");
    }
    for host in [format!("localhost:{port}"), "LOCALHOST".into(), format!("127.0.0.1:{port}"), format!("[::1]:{port}")]
    {
        assert_eq!(server.get_as("/api/v1/status", &host).await, 200, "{host}");
    }
}

#[tokio::test]
async fn the_bind_address_and_the_configured_names_are_this_server() {
    let config = Config { bind: "0.0.0.0:5000".into(), allowed_hosts: vec!["gds.example".into()], ..FakeGds::config() };
    let gds = FakeGds::start_with(&[&TestPlugin], empty_dictionary(), config).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(groundkit_shell::serve(gds.core.clone(), listener, Default::default(), std::future::pending()));
    let server = Server { gds, address, http: reqwest::Client::new() };
    // Bound to every interface: any address of the machine, never a name that was not given.
    for host in ["192.0.2.7:5000", "gds.example", "GDS.example:5000"] {
        assert_eq!(server.get_as("/api/v1/status", host).await, 200, "{host}");
    }
    for host in ["other.example", "gds.example.evil.example"] {
        assert_eq!(server.get_as("/api/v1/status", host).await, 403, "{host}");
    }
}

#[tokio::test]
async fn an_origin_that_is_not_text_is_refused_as_another_site() {
    let server = Server::start().await;
    let origin = reqwest::header::HeaderValue::from_bytes(b"http://\xe9vil.example").unwrap();
    let request = server.http.post(format!("http://{}/api/v1/link", server.address));
    let refused = request.header("origin", origin).json(&json!({"enabled": false})).send().await.unwrap();
    assert_eq!(refused.status().as_u16(), 403);
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
}

#[tokio::test]
async fn a_request_sent_by_a_page_of_another_site_is_refused() {
    let server = Server::start().await;
    let own = format!("http://{}", server.address);
    let off = json!({"enabled": false});
    // Another site, another port of this machine, a page without an origin of its own.
    let port = server.address.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
    let neighbour = format!("http://127.0.0.1:{}", port.wrapping_add(1));
    let (user, other_scheme) = (format!("http://evil.example@{}", server.address), format!("ftp://{}", server.address));
    for origin in ["http://evil.example", &neighbour, "null", &user, &other_scheme, &server.address] {
        assert_eq!(server.post_from("/api/v1/link", Some(origin), off.clone()).await, 403, "{origin}");
        assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected", "{origin}");
    }
    // The route of a plugin is behind the same check.
    assert_eq!(server.post_from("/api/v1/test/panic", Some("http://evil.example"), json!("x")).await, 403);
    assert_eq!(server.post_from("/api/v1/test/panic", Some(&own), json!("x")).await, 200);
    // The page of this server, and a client that is no browser.
    assert_eq!(server.post_from("/api/v1/link", Some(&own), json!({"enabled": true})).await, 200);
    // Behind a proxy that adds TLS the page is `https` and this server is not.
    let behind_tls = format!("https://{}", server.address);
    assert_eq!(server.post_from("/api/v1/link", Some(&behind_tls), json!({"enabled": true})).await, 200);
    assert_eq!(server.post_from("/api/v1/link", None, off).await, 200);
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "disabled");
}

#[tokio::test]
async fn every_route_the_core_keeps_from_plugins_is_one_it_serves() {
    // The other direction (a route served is in the list) is asserted where the routes are built.
    let server = Server::start().await;
    for name in groundkit_core::CORE_ROUTES {
        let (_, answer) = server.get(&format!("/api/v1/{name}")).await;
        assert_ne!(answer["error"]["code"], "not_found", "{name}");
    }
}

#[tokio::test]
async fn the_versions_served_are_listed_and_a_ground_time_read_can_be_given_back() {
    let server = Server::start().await;
    assert_eq!(server.get("/api").await, (200, json!({"versions": [1]})));
    assert_eq!(server.get("/api/v1/version").await.1["revision"], groundkit_core::API_REVISION);
    server.gds.receive(&[1]).await;
    let (_, page) = server.get("/api/v1/records?kind=t.sample").await;
    let time = page["records"][0]["ground_time"].as_str().unwrap().to_string();
    let count = |query: String| {
        let server = &server;
        async move {
            server.get(&format!("/api/v1/records?kind=t.sample&{query}")).await.1["records"].as_array().map(Vec::len)
        }
    };
    // From inclusive, to exclusive.
    assert_eq!((count(format!("from={time}")).await, count(format!("to={time}")).await), (Some(1), Some(0)));
    let (status, refused) = server.get("/api/v1/records?from=yesterday").await;
    assert_eq!((status, refused["error"]["code"].as_str()), (400, Some("bad_request")));
}

#[tokio::test]
async fn a_query_parameter_a_route_does_not_declare_is_refused() {
    let server = Server::start().await;
    let refused = |answer: (u16, Value), name: &str, takes: &str| {
        let message = format!("unknown parameter \"{name}\"; {takes}");
        assert_eq!(answer, (400, json!({"error": {"code": "bad_request", "message": message}})));
    };
    let none = "this route takes no parameter";
    // Core routes that read no query, and one that reads `run` alone.
    for route in ["version", "status", "kinds", "runs", "cursor"] {
        assert_eq!(server.get(&format!("/api/v1/{route}")).await.0, 200, "{route}");
        refused(server.get(&format!("/api/v1/{route}?bogus=1")).await, "bogus", none);
    }
    refused(server.get("/api/v1/dictionary?run=1&limit=2").await, "limit", "this route takes: run");
    refused(server.get("/api/v1/stream?kind=t.sample&limit=2").await, "limit", "this route takes: after_seq, kind");
    assert_eq!(server.get("/api/v1/dictionary?run=1").await.0, 200);

    // A route of a plugin takes what the plugin declared for it, by method; one it declared nothing for takes none.
    assert_eq!(server.get("/api/v1/test/item/a?color=red&size=2&color=blue").await.0, 200);
    refused(server.get("/api/v1/test/item/a?color=red&shape=round").await, "shape", "this route takes: color, size");
    refused(server.post("/api/v1/test/item/a?color=red", json!({})).await, "color", none);
    refused(server.get("/api/v1/test/hello?x").await, "x", none);
    refused(server.get("/api/v1/test/hello?=1").await, "", none);
    assert_eq!(server.get("/api/v1/test/hello?").await.0, 200);

    // The request is refused before its route acts: the link stays enabled, nothing is sent.
    refused(server.post("/api/v1/link?enabled=false", json!({"enabled": false})).await, "enabled", none);
    refused(server.post("/api/v1/raw?dry_run=true", json!({"data": "AQID"})).await, "dry_run", none);
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
    assert!(server.gds.link.sent().is_empty());

    // What is not a route stays a 404, and the page is not part of the API.
    assert_eq!(server.get("/api/v1/nope?bogus=1").await.0, 404);
    let page = server.http.get(format!("http://{}/?run=2", server.address)).send().await.unwrap();
    assert_eq!(page.status(), 200);
}

#[tokio::test]
async fn the_path_of_the_api_with_a_slash_is_no_route_and_says_so() {
    let server = Server::start().await;
    let no_route = (404, json!({"error": {"code": "not_found", "message": "no such route"}}));
    for path in ["/api/v1", "/api/v1/", "/api/v1/?x=1", "/api/v1/nope"] {
        assert_eq!(server.get(path).await, no_route, "{path}");
    }
    assert_eq!(server.post("/api/v1/", json!({})).await, no_route);
}

#[tokio::test]
async fn a_member_the_body_of_a_route_does_not_have_is_refused() {
    let server = Server::start().await;
    let refused = |answer: (u16, Value), message: &str| {
        assert_eq!(answer, (400, json!({"error": {"code": "bad_request", "message": message}})));
    };
    refused(
        server.post("/api/v1/link", json!({"enabled": false, "enable": true})).await,
        "\"enable\" is not a member of the body, which has \"enabled\"",
    );
    assert_eq!(server.get("/api/v1/status").await.1["link"]["state"], "connected");
    refused(
        server.post("/api/v1/raw", json!({"data": "AQID", "dry_run": true})).await,
        "\"dry_run\" is not a member of the body, which has \"data\"",
    );
    assert!(server.gds.link.sent().is_empty());
    refused(server.post("/api/v1/link", json!([true])).await, "the body is not an object, which has \"enabled\"");
}
