//! The routes of the files plugin over a core on the test doubles: the test is the flight side.
//! What needs flight software that answers (receipts, a link that is lost) is in `tests/files`.

use groundkit_core::serde_json::{json, Value};
use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_core::{Dictionary, KindSpec, Manifest, Plugin, PluginConfig, Registry};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const FILE_PACKET: u16 = 3;

/// The record kind of events, which the files plugin reads for the receipts of the flight side.
struct EventKind;

impl Plugin for EventKind {
    fn manifest(&self) -> Manifest {
        Manifest { name: "events", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> groundkit_core::Result<()> {
        reg.add_kind(KindSpec::new("fprime.event", "an event"))
    }
}

struct Server {
    gds: FakeGds,
    api: String,
    http: reqwest::Client,
    /// The directory of uplink and downlink files, removed when the test ends.
    store: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.store);
    }
}

impl Server {
    /// A core with the files plugin, its files in a directory of this test, served on a free port.
    async fn start(test: &str, options: &[(&str, &str)]) -> Server {
        Server::start_with(test, options, empty_dictionary()).await
    }

    async fn start_with(test: &str, options: &[(&str, &str)], dictionary: Dictionary) -> Server {
        // The tests of this file run at once in one process: the number keeps apart two that give one name.
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let number = STARTED.fetch_add(1, Ordering::Relaxed);
        let store = std::env::temp_dir().join(format!("gk-files-{test}-{}-{number}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        let mut files = PluginConfig::default();
        for (name, value) in options {
            files.set(name, value);
        }
        let mut config = FakeGds::config();
        config.plugins.insert("files".into(), files);
        let plugin = groundkit_files::FilesPlugin { directory: Some(store.clone()) };
        let gds = FakeGds::start_with(&[&EventKind, &plugin], dictionary, config).await.unwrap();
        gds.wait_for_link(groundkit_core::LinkState::Connected).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}/api/v1/files", listener.local_addr().unwrap());
        let app = groundkit_shell::router(gds.core.clone());
        tokio::spawn(async move { groundkit_core::axum::serve(listener, app).await });
        Server { gds, api, http: reqwest::Client::new(), store }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = self.http.get(format!("{}{path}", self.api)).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str) -> (u16, Value) {
        let response = self.http.post(format!("{}{path}", self.api)).json(&json!({})).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
    }

    /// Upload `content`: the status and the answer, or the message of the refusal.
    async fn upload(&self, query: &[(&str, &str)], content: &[u8]) -> (u16, Value) {
        let request = self.http.post(format!("{}/uplink", self.api)).query(query).body(content.to_vec());
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let answer: Value = response.json().await.unwrap();
        (status, if status == 200 { answer } else { answer["error"]["message"].clone() })
    }

    /// The status of an upload of which only the header arrives, announcing `length` bytes.
    async fn announce(&self, length: u64) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let address = self.api.strip_prefix("http://").unwrap().split('/').next().unwrap();
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        let path = "/api/v1/files/uplink?name=a.bin&destination=a.bin";
        let head = format!("POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Length: {length}\r\n\r\n");
        client.write_all(head.as_bytes()).await.unwrap();
        let mut answer = [0; 12];
        let read = tokio::time::timeout(Duration::from_secs(10), client.read_exact(&mut answer));
        read.await.expect("no answer before the content").unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// The newest uplink of that name.
    async fn uplink(&self, name: &str) -> Value {
        let (_, queue) = self.get("/uplink").await;
        queue["files"].as_array().unwrap().iter().rev().find(|f| f["name"] == name).cloned().unwrap_or(Value::Null)
    }

    async fn downlinks(&self) -> Vec<Value> {
        self.get("/downlink").await.1["transfers"].as_array().unwrap().clone()
    }

    /// The file packets sent to the flight side, without the packet type.
    fn sent(&self) -> Vec<Vec<u8>> {
        let stream: Vec<u8> = self.gds.link.sent().iter().flat_map(|frame| frame.to_vec()).collect();
        let (mut packets, mut at) = (Vec::new(), 0);
        while at + 2 <= stream.len() {
            let length = u16::from_be_bytes([stream[at], stream[at + 1]]) as usize;
            let packet = &stream[at + 2..at + 2 + length];
            if packet[..2] == FILE_PACKET.to_be_bytes() {
                packets.push(packet[2..].to_vec());
            }
            at += 2 + length;
        }
        packets
    }

    /// No plugin faulted.
    fn healthy(&self) {
        let status = self.gds.core.status.snapshot();
        for (name, plugin) in status["plugins"].as_object().unwrap() {
            assert!(plugin["fault"].is_null(), "{name}: {}", plugin["fault"]);
        }
    }
}

/// Poll until `condition` gives a value.
macro_rules! wait_for {
    ($what:expr, $condition:expr) => {{
        let mut found = None;
        for _ in 0..3000 {
            found = $condition;
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        found.unwrap_or_else(|| panic!("timed out waiting for {}", $what))
    }};
}

/// The names in `directory`; none when it is not there.
fn names(directory: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(directory).into_iter().flatten();
    let mut names: Vec<String> = entries.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

// The file packets of the flight side.

fn start(seq: u32, size: u32, source: &[u8], destination: &[u8]) -> Vec<u8> {
    let mut packet = FILE_PACKET.to_be_bytes().to_vec();
    packet.push(0);
    packet.extend(seq.to_be_bytes());
    packet.extend(size.to_be_bytes());
    for path in [source, destination] {
        packet.push(path.len() as u8);
        packet.extend(path);
    }
    packet
}

fn data(seq: u32, offset: u32, chunk: &[u8]) -> Vec<u8> {
    let mut packet = FILE_PACKET.to_be_bytes().to_vec();
    packet.push(1);
    packet.extend(seq.to_be_bytes());
    packet.extend(offset.to_be_bytes());
    packet.extend((chunk.len() as u16).to_be_bytes());
    packet.extend(chunk);
    packet
}

/// The checksum of an end packet: the sum of the 32-bit words of the file.
fn checksum(chunks: &[&[u8]]) -> u32 {
    let mut whole = chunks.concat();
    whole.resize(whole.len().div_ceil(4) * 4, 0);
    whole.chunks(4).fold(0u32, |sum, word| sum.wrapping_add(u32::from_be_bytes(word.try_into().unwrap())))
}

fn end(seq: u32, chunks: &[&[u8]]) -> Vec<u8> {
    let mut packet = FILE_PACKET.to_be_bytes().to_vec();
    packet.push(2);
    packet.extend(seq.to_be_bytes());
    packet.extend(checksum(chunks).to_be_bytes());
    packet
}

fn cancel(seq: u32) -> Vec<u8> {
    let mut packet = FILE_PACKET.to_be_bytes().to_vec();
    packet.push(3);
    packet.extend(seq.to_be_bytes());
    packet
}

/// N9-1: the name of an upload is the name on the spacecraft only. The copy on the GDS host has a
/// generated name, and a path the file packet cannot carry is refused.
/// LNK-12: the queue says when data was last received, beside the link state.
#[tokio::test]
async fn the_queue_has_the_time_of_the_last_received_data() {
    let server = Server::start("last-received", &[]).await;
    let (_, queue) = server.get("/uplink").await;
    assert_eq!((&queue["link"], queue.get("last_received")), (&json!("connected"), Some(&Value::Null)));
    server.gds.receive(&[0, 1]).await;
    let (_, queue) = server.get("/uplink").await;
    assert_eq!(queue["last_received"], server.gds.core.status.snapshot()["link"]["last_received"]);
    assert!(groundkit_core::Timestamp::from_iso(queue["last_received"].as_str().unwrap()).is_some(), "{queue}");
}

#[tokio::test]
async fn an_upload_is_staged_under_a_generated_name_or_refused_with_a_message() {
    let server = Server::start("names", &[]).await;
    let staging = server.store.join("uplink");
    assert_eq!(server.post("/uplink/pause").await.0, 200);

    // Names that would leave the staging directory if they were used as a path there.
    let hostile = [
        "../../n9-escape.bin",
        "..\\..\\n9-escape.bin",
        "/tmp/n9-escape.bin",
        "C:\\n9\\n9-escape.bin",
        "a/b/n9-escape.bin",
        "~/n9-escape.bin",
        &"n".repeat(150),
        "n9 escape\u{202e}.bin",
    ];
    for (at, name) in hostile.iter().enumerate() {
        let destination = format!("n9-{at}.bin");
        let (status, answer) = server.upload(&[("name", name), ("destination", &destination)], b"content").await;
        assert_eq!((status, answer["destination"].as_str()), (200, Some(destination.as_str())), "{name:?}");
    }
    let staged = names(&staging);
    assert_eq!(staged.len(), hostile.len());
    for name in &staged {
        let generated =
            name.strip_prefix("up-").is_some_and(|rest| rest.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
        assert!(generated, "{name:?} is not a generated name");
    }
    // Nothing else was written: the store holds the staging directory alone.
    assert!(
        names(&server.store).iter().all(|name| name == "uplink" || name == "downlink"),
        "{:?}",
        names(&server.store)
    );
    assert!(!Path::new("/tmp/n9-escape.bin").exists());

    let long = "d".repeat(256);
    let accented = "\u{e9}".repeat(128);
    let long_name = format!("{}.bin", "n".repeat(250));
    let long_source = "n".repeat(256 - staging.to_string_lossy().len() - 1);
    let refused: [(&[(&str, &str)], &str); 21] = [
        (&[("name", "")], "not a usable file name"),
        (&[("name", "..")], "not a usable file name"),
        (&[("name", ".")], "not a usable file name"),
        (&[("name", "a/..")], "not a usable file name"),
        (&[("name", "a/")], "not a usable file name"),
        (&[("name", "nul\0.bin")], "not a usable file name"),
        // The name is the destination in a directory: a control character is refused there.
        (&[("name", "line\n.bin"), ("directory", "")], "destination path holds a control character"),
        // The name is also the end of the source path of the start packet, whatever the destination.
        (&[("name", "a\nb\x1b[2J.bin"), ("destination", "/ok.bin")], "source path holds a control character"),
        (&[("name", "a.bin"), ("destination", "/ok.bin"), ("store", "s\x07")], "source path holds a control character"),
        (&[("name", "a.bin")], "no destination on the spacecraft is given"),
        (&[("name", "a.bin"), ("destination", "d\0.bin")], "destination path holds a control character"),
        (&[("name", "a.bin"), ("destination", "d\x1f.bin")], "destination path holds a control character"),
        (&[("name", "a.bin"), ("destination", "d\x7f.bin")], "destination path holds a control character"),
        (&[("name", "a.bin"), ("destination", "dir/")], "names no file"),
        (&[("name", "a.bin"), ("destination", "dir/.")], "names no file"),
        (&[("name", "a.bin"), ("destination", "dir/..")], "names no file"),
        (&[("name", "a.bin"), ("destination", "..")], "names no file"),
        (
            &[("name", "a.bin"), ("destination", &long)],
            "destination path is 256 bytes long in UTF-8; the file packet carries at most 255",
        ),
        // 128 characters, 256 bytes: the limit counts bytes.
        (&[("name", "a.bin"), ("destination", &accented)], "destination path is 256 bytes long"),
        (&[("name", &long_name), ("directory", "/d")], "destination path is 257 bytes long"),
        // The source path that is sent is the name in the uplink directory of the GDS.
        (
            &[("name", &long_source), ("destination", "a.bin")],
            "is 256 bytes long in UTF-8; the file packet carries at most 255",
        ),
    ];
    for (query, message) in refused {
        let (status, answer) = server.upload(query, b"x").await;
        assert!(status == 422 && answer.as_str().unwrap().contains(message), "{query:?}: {status} {answer}");
    }
    assert_eq!(names(&staging), staged, "a refused upload wrote a file");
    assert_eq!(server.upload(&[("name", "s.bin"), ("destination", "s.bin"), ("packets", "1,x")], b"x").await.0, 422);

    // At the limit: accepted as given, not cut, with a notice for the characters outside ASCII.
    let limit = format!("{}a", "\u{e9}".repeat(127));
    let (status, answer) = server.upload(&[("name", "a.bin"), ("destination", &limit)], b"x").await;
    assert_eq!((status, answer["destination"].as_str()), (200, Some(limit.as_str())));
    assert!(answer["notice"].is_string(), "{answer}");
    let (_, plain) = server.upload(&[("name", "n9 with space.txt"), ("directory", "")], b"x").await;
    assert_eq!((plain["destination"].as_str(), &plain["notice"]), (Some("n9 with space.txt"), &Value::Null));
    assert!(server.sent().is_empty(), "a paused queue sent a packet");
    server.healthy();
}

/// FIL-2, FIL-3: what a flight side can send wrongly. Each case ends as a transfer in the expected
/// state or as a report, and nothing faults.
#[tokio::test]
async fn downlink_packets_that_are_wrong_are_reported_and_leave_no_file_outside_the_directory() {
    let server = Server::start("downlink", &[("timeout", "1.5")]).await;
    let (a, b, c) = (&[b'A'; 300][..], &[b'B'; 300][..], &[b'C'; 77][..]);
    let whole = [a, b, c];
    let mut corrupt = b.to_vec();
    corrupt[0] = b'X';
    let good = start(0, 677, b"/src/good.bin", b"good.bin");
    type Case<'a> = (&'a str, Vec<Vec<u8>>, Option<(&'a str, &'a str)>, Option<&'a str>);
    let cases: Vec<Case> = vec![
        // (what, packets, the transfer expected and its state, text expected in a report)
        (
            "a good file",
            vec![good.clone(), data(1, 0, a), data(2, 300, b), data(3, 600, c), end(4, &whole)],
            Some(("good.bin", "finished")),
            None,
        ),
        ("data without a start", vec![data(1, 0, a)], None, Some("data packet without a transfer")),
        ("end without a start", vec![end(2, &[a])], None, Some("end packet without a transfer")),
        ("cancel without a start", vec![cancel(3)], None, Some("cancel packet without a transfer")),
        (
            "unknown file packet type",
            vec![[&FILE_PACKET.to_be_bytes()[..], &[9, 0, 0, 0, 0]].concat()],
            None,
            Some("unknown file packet type 9"),
        ),
        ("truncated start", vec![good[..11].to_vec()], None, Some("truncated file packet")),
        ("truncated data", vec![data(1, 0, a)[..9].to_vec()], None, Some("truncated file packet")),
        (
            "data shorter than its length",
            vec![data(1, 0, a)[..308].to_vec()],
            None,
            Some("says 300 bytes and holds 295"),
        ),
        ("truncated end", vec![end(1, &[a])[..8].to_vec()], None, Some("truncated file packet")),
        ("bytes after an end packet", vec![[end(1, &[a]), b"x".to_vec()].concat()], None, Some("after the end")),
        ("empty file packet", vec![FILE_PACKET.to_be_bytes().to_vec()], None, Some("truncated file packet")),
        (
            "duplicated data",
            vec![
                start(0, 677, b"s", b"dup.bin"),
                data(1, 0, a),
                data(1, 0, a),
                data(2, 300, b),
                data(3, 600, c),
                end(4, &whole),
            ],
            Some(("dup.bin", "finished")),
            Some("duplicated or out of order"),
        ),
        (
            "out-of-order data",
            vec![start(0, 677, b"s", b"order.bin"), data(2, 300, b), data(1, 0, a), data(3, 600, c), end(4, &whole)],
            Some(("order.bin", "finished")),
            Some("duplicated or out of order"),
        ),
        (
            "a lost data packet",
            vec![start(0, 677, b"s", b"lost.bin"), data(1, 0, a), data(3, 600, c), end(4, &whole)],
            Some(("lost.bin", "failed")),
            Some("packets were lost"),
        ),
        (
            "corrupted data",
            vec![
                start(0, 677, b"s", b"corrupt.bin"),
                data(1, 0, a),
                data(2, 300, &corrupt),
                data(3, 600, c),
                end(4, &whole),
            ],
            Some(("corrupt.bin", "failed")),
            None,
        ),
        (
            "data past the file size",
            vec![start(0, 10, b"s", b"past.bin"), data(1, 0, a), end(2, &[a])],
            Some(("past.bin", "failed")),
            Some("ends after the file size"),
        ),
        // Fewer bytes than announced, as `SendPartial` sends: finished.
        (
            "a file shorter than announced",
            vec![start(0, 677, b"s", b"short.bin"), data(1, 0, a), end(2, &[a])],
            Some(("short.bin", "finished")),
            None,
        ),
        (
            "a canceled file",
            vec![start(0, 677, b"s", b"cancel.bin"), data(1, 0, a), cancel(2)],
            Some(("cancel.bin", "canceled")),
            None,
        ),
        (
            "a start during a transfer",
            vec![
                start(0, 677, b"s", b"first.bin"),
                data(1, 0, a),
                start(0, 77, b"s", b"second.bin"),
                data(1, 0, c),
                end(2, &[c]),
            ],
            Some(("first.bin", "failed")),
            Some("start packet during a transfer"),
        ),
        (
            "a name outside the storage",
            vec![start(0, 77, b"s", b"../../../outside.bin"), data(1, 0, c), end(2, &[c])],
            Some(("_.._.._.._outside.bin", "finished")),
            None,
        ),
        // A name that ends as a file being received once did is a file like any other.
        (
            "a name that ends in .part",
            vec![start(0, 77, b"s", b"q.part"), data(1, 0, c), end(2, &[c])],
            Some(("q.part", "finished")),
            None,
        ),
        ("an unusable name", vec![start(0, 77, b"s", b".."), data(1, 0, c), end(2, &[c])], Some(("", "failed")), None),
        ("an empty name", vec![start(0, 77, b"s", b""), data(1, 0, c), end(2, &[c])], Some(("", "failed")), None),
    ];
    for (what, packets, expected, report) in cases {
        for packet in &packets {
            server.gds.receive(packet).await;
        }
        let mut reason = Value::Null;
        if let Some((name, state)) = expected {
            // `receive` returns once the packet is counted, which is before the plugin has handled it.
            let found =
                |transfers: Vec<Value>| transfers.into_iter().rev().find(|t| t["name"] == name && t["state"] == state);
            reason = wait_for!(format!("{what}: a {state} transfer named {name:?}"), found(server.downlinks().await))
                ["reason"]
                .clone();
        }
        if let Some(report) = report {
            // The report too is written by the plugin, after `receive` has returned.
            wait_for!(format!("{what}: a report with {report:?}"), {
                let reports = server.gds.records(&["fprime.file.problem", "gds.decode_error"]).await;
                reports.iter().any(|r| r.body.to_string().contains(report)).then_some(())
            });
        }
        // A transfer that did not end well says why, by its reason or by a report.
        let ended_well = expected.is_none_or(|(_, state)| state == "finished" || state == "canceled");
        assert!(ended_well || reason.is_string() || report.is_some(), "{what}: no reason");
        server.healthy();
    }

    // Every file received whole is directly inside the downlink directory, and the one that lost a packet
    // under a name that says so; nothing is left of any other failed or canceled one.
    let downlink = server.store.join("downlink");
    let mut expected = vec![
        "_.._.._.._outside.bin",
        ".partial",
        "dup.bin",
        "good.bin",
        "lost.bin.incomplete",
        "order.bin",
        "q.part",
        "second.bin",
        "short.bin",
    ];
    expected.sort();
    assert_eq!(names(&downlink), expected);
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
    let (_, listing) = server.get("/downlink").await;
    let listed: Vec<&str> = listing["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(listed, expected[1..]);
    assert_eq!(server.get("/downlink/.partial").await.0, 404);
    let part = server.http.get(format!("{}/downlink/q.part", server.api)).send().await.unwrap();
    assert_eq!((part.status().as_u16(), part.bytes().await.unwrap().as_ref()), (200, c));
    assert!(!server.store.join("outside.bin").exists() && !server.store.parent().unwrap().join("outside.bin").exists());
    // Reordered and duplicated data gives the right file.
    for name in ["good.bin", "dup.bin", "order.bin"] {
        assert_eq!(std::fs::read(downlink.join(name)).unwrap(), whole.concat(), "{name}");
    }

    // A download of a path outside the directory, or of a link, is refused; the file itself is an attachment.
    for path in ["/downlink/..%2F..%2Groundkit.db", "/downlink/%2Fetc%2Fpasswd", "/downlink/..", "/downlink/nothing"] {
        assert_eq!(server.get(path).await.0, 404, "{path}");
    }
    std::os::unix::fs::symlink("/etc/passwd", downlink.join("link.bin")).unwrap();
    assert_eq!(server.get("/downlink/link.bin").await.0, 404);
    std::fs::remove_file(downlink.join("link.bin")).unwrap();
    let response = server.http.get(format!("{}/downlink/good.bin", server.api)).send().await.unwrap();
    let header = |name: &str| response.headers()[name].to_str().unwrap().to_string();
    assert!(header("content-disposition").starts_with("attachment"));
    assert_eq!(
        (header("x-content-type-options"), header("content-type")),
        ("nosniff".into(), "application/octet-stream".into())
    );
    assert_eq!(response.bytes().await.unwrap(), whole.concat());
    let (_, listing) = server.get("/downlink").await;
    assert_eq!(listing["directory"], downlink.to_string_lossy().as_ref());

    // FIL-2: a downlink without data ends as failed, with the reason.
    for packet in [start(0, 677, b"s", b"timeout.bin"), data(1, 0, a)] {
        server.gds.receive(&packet).await;
    }
    let timed = wait_for!("the time-out", {
        server.downlinks().await.into_iter().find(|t| t["name"] == "timeout.bin" && t["state"] == "failed")
    });
    assert!(timed["reason"].is_string(), "{timed}");
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());

    // File content is in files only: no record holds a file packet.
    assert!(server.gds.records(&["fprime.file.packet"]).await.is_empty());
    let progress = server.gds.records(&["fprime.file.downlink"]).await;
    assert!(!progress.is_empty() && progress.iter().all(|r| r.entity.is_some()));
    server.healthy();
}

/// FIL-11: a lost packet fails the transfer, whatever the checksum says, and what was received is kept
/// under a name that says it is incomplete.
#[tokio::test]
async fn a_downlink_that_lost_a_packet_fails_and_is_kept_as_incomplete() {
    let server = Server::start("lost", &[("timeout", "1.5")]).await;
    let downlink = server.store.join("downlink");
    let (a, b, zeros) = (&[b'A'; 300][..], &[b'B'; 300][..], &[0; 77][..]);
    let whole = end(4, &[a, b, zeros]);
    let long = "n".repeat(255);
    let failed = async |destination: &str, packets: &[Vec<u8>]| {
        let before = server.downlinks().await.len();
        for packet in packets {
            server.gds.receive(packet).await;
        }
        wait_for!(format!("the end of {destination}"), {
            let ended = |t: &Value| t["destination"] == destination && t["state"] != "transferring";
            server.downlinks().await.into_iter().skip(before).find(ended)
        })
    };
    let first = |name: &str| start(0, 677, b"s", name.as_bytes());

    // The packet lost holds zeros, which add nothing to the checksum. A second one replaces no file.
    for kept in ["zeros.bin.incomplete", "zeros.bin.incomplete.1"] {
        let lost = failed("zeros.bin", &[first("zeros.bin"), data(1, 0, a), data(2, 300, b), whole.clone()]).await;
        assert_eq!((&lost["state"], &lost["name"]), (&json!("failed"), &json!("zeros.bin")), "{lost}");
        let reason = lost["reason"].as_str().unwrap();
        assert!(reason.contains("packets were lost: 1") && reason.ends_with(&format!("kept as {kept}")), "{reason}");
        assert_eq!(std::fs::read(downlink.join(kept)).unwrap(), [a, b].concat());
    }
    // A duplicate of another packet does not stand for the one that was lost.
    let packets = [first("again.bin"), data(1, 0, a), data(3, 600, zeros), data(1, 0, a), end(4, &[a])];
    assert_eq!(failed("again.bin", &packets).await["state"], "failed");
    // However the transfer fails, and whatever the length of the name.
    let late = failed("late.bin", &[first("late.bin"), data(2, 300, b)]).await;
    assert!(late["reason"].as_str().unwrap().starts_with("no data for"), "{late}");
    assert_eq!(failed(&long, &[first(&long), data(1, 0, a), end(3, &[a])]).await["state"], "failed");
    // A lost packet that comes after all is not lost.
    let packets = [first("whole.bin"), data(3, 600, zeros), data(1, 0, a), data(2, 300, b), whole];
    assert_eq!(failed("whole.bin", &packets).await["state"], "finished");
    // The flight side gave this one up: nothing is kept.
    assert_eq!(failed("given-up.bin", &[first("given-up.bin"), data(2, 300, b), cancel(3)]).await["state"], "canceled");

    let expected = [
        ".partial",
        "again.bin.incomplete",
        "late.bin.incomplete",
        &format!("{}.incomplete", &long[..240]),
        "whole.bin",
        "zeros.bin.incomplete",
        "zeros.bin.incomplete.1",
    ];
    assert_eq!(names(&downlink), expected);
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
    // Listed and served under that name, never under the name of the file.
    let (_, listing) = server.get("/downlink").await;
    let listed: Vec<&str> = listing["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(listed, expected[1..]);
    assert_eq!(server.get("/downlink/zeros.bin").await.0, 404);
    assert_eq!(server.get("/downlink/zeros.bin.incomplete").await.0, 200);
    server.healthy();
}

/// FIL-2: a data packet of no bytes writes nothing, so it changes neither the file nor its progress, wherever
/// it comes. It has a sequence index as any other packet.
#[tokio::test]
async fn a_data_packet_of_no_bytes_changes_neither_the_file_nor_its_progress() {
    let server = Server::start("no-bytes", &[]).await;
    let (a, b, zeros) = (&[b'A'; 300][..], &[b'B'; 300][..], &[0; 77][..]);
    let whole = [a, b, zeros];
    let none = |seq: u32, offset: u32| data(seq, offset, &[]);
    type Case<'a> = (&'a str, Vec<Vec<u8>>, &'a str, &'a [&'a [u8]], u32);
    let cases: Vec<Case> = vec![
        // (the file, the packets after its start packet, how it ends, its content, the problems reported)
        (
            "first",
            vec![none(1, 0), data(2, 0, a), data(3, 300, b), data(4, 600, zeros), end(5, &whole)],
            "finished",
            &whole,
            0,
        ),
        (
            "ahead",
            vec![none(1, 300), data(2, 0, a), data(3, 300, b), data(4, 600, zeros), end(5, &whole)],
            "finished",
            &whole,
            0,
        ),
        (
            "middle",
            vec![data(1, 0, a), none(2, 300), data(3, 300, b), data(4, 600, zeros), end(5, &whole)],
            "finished",
            &whole,
            0,
        ),
        // Reported for its own offset; the packet after it is where it should be.
        (
            "far",
            vec![data(1, 0, a), none(2, 677), data(3, 300, b), data(4, 600, zeros), end(5, &whole)],
            "finished",
            &whole,
            1,
        ),
        (
            "last",
            vec![data(1, 0, a), data(2, 300, b), data(3, 600, zeros), none(4, 677), end(5, &whole)],
            "finished",
            &whole,
            0,
        ),
        (
            "two",
            vec![none(1, 300), none(2, 300), data(3, 0, a), data(4, 300, b), data(5, 600, zeros), end(6, &whole)],
            "finished",
            &whole,
            0,
        ),
        // The same packet twice: a duplicate, as of a packet with data.
        (
            "twice",
            vec![data(1, 0, a), none(2, 300), none(2, 300), data(3, 300, b), data(4, 600, zeros), end(5, &whole)],
            "finished",
            &whole,
            1,
        ),
        // A part of a file (`SendPartial`): the progress is what was received.
        ("part", vec![data(1, 0, a), none(2, 300), none(3, 677), end(4, &[a])], "finished", &whole[..1], 1),
        // Beyond the size of the file, as a packet with data.
        ("beyond", vec![none(1, 678), data(2, 0, a), end(3, &[a])], "finished", &whole[..1], 1),
        // One that is lost is a gap as any other: what it held is not known.
        ("lost", vec![data(1, 0, a), data(3, 300, b), data(4, 600, zeros), end(5, &whole)], "failed", &whole, 1),
    ];
    for (name, packets, state, content, problems) in cases {
        server.gds.receive(&start(0, 677, b"s", name.as_bytes())).await;
        for packet in &packets {
            server.gds.receive(packet).await;
        }
        let ended = wait_for!(
            format!("the end of {name}"),
            server.downlinks().await.into_iter().find(|t| t["name"] == name && t["state"] != "transferring")
        );
        let content = content.concat();
        assert_eq!((&ended["state"], &ended["done"]), (&json!(state), &json!(content.len())), "{name}: {ended}");
        assert_eq!(ended["problems"], problems, "{name}: {:?}", server.reports().await);
        let kept = if state == "failed" { format!("{name}.incomplete") } else { name.to_string() };
        assert_eq!(std::fs::read(server.store.join("downlink").join(kept)).unwrap(), content, "{name}");
    }
    server.healthy();
}

/// FIL-11: a transfer in progress when the GDS stops ends as any other that fails.
#[tokio::test]
async fn a_downlink_in_progress_when_the_gds_stops_fails_and_leaves_no_partial_file() {
    // (the sequence index of the data packet, the files in the downlink directory after the stop)
    for (seq, kept) in [(1, vec![".partial"]), (2, vec![".partial", "stopped.bin.incomplete"])] {
        let server = Server::start("stopped", &[]).await;
        for packet in [start(0, 677, b"s", b"stopped.bin"), data(seq, 0, &[b'A'; 300])] {
            server.gds.receive(&packet).await;
        }
        wait_for!("the data", server.downlinks().await.into_iter().find(|t| t["done"] == 300));
        server.gds.core.stop().await.unwrap();
        let downlink = server.store.join("downlink");
        assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
        assert_eq!(names(&downlink), kept);
        let ended = server.downlinks().await.remove(0);
        assert_eq!(ended["state"], "failed");
        assert!(ended["reason"].as_str().unwrap().starts_with("the GDS stopped"), "{ended}");
    }
}

/// A list of packets that names one the file does not have is refused when the file is uploaded, with the
/// number of data packets the file has: nothing is queued, staged or sent, and the transfer cannot end as
/// sent with a part of its list.
#[tokio::test]
async fn a_list_of_packets_that_reaches_beyond_the_file_is_refused() {
    let server = Server::start("beyond", &[("cooldown", "0")]).await;
    let content = vec![7; 2000];
    let before = server.sent().len();
    // (packets, chunk, bytes of the file, the refusal)
    let cases = [
        (
            "2,9,3",
            None,
            2000,
            "packets: packet 9 is beyond the end of the file: 2000 bytes are 8 data packets of 256 bytes",
        ),
        (
            "1,2,3,4,5,6",
            None,
            1000,
            "packets: packet 5 is beyond the end of the file: 1000 bytes are 4 data packets of 256 bytes",
        ),
        (
            "3",
            Some("1000"),
            2000,
            "packets: packet 3 is beyond the end of the file: 2000 bytes are 2 data packets of 1000 bytes",
        ),
        ("1", None, 0, "packets: packet 1 is beyond the end of the file: 0 bytes are 0 data packets of 256 bytes"),
    ];
    for (packets, chunk, size, refusal) in cases {
        let mut query = vec![("name", "b.bin"), ("destination", "/flight/b.bin"), ("packets", packets)];
        query.extend(chunk.map(|chunk| ("chunk", chunk)));
        assert_eq!(server.upload(&query, &content[..size]).await, (422, json!(refusal)), "{packets}");
    }
    // The same when the size of the file is known only once it has arrived (a body sent in chunks).
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let address = server.api.strip_prefix("http://").unwrap().split('/').next().unwrap();
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        let path = "/api/v1/files/uplink?name=b.bin&destination=/flight/b.bin&packets=9";
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: {address}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        let part = format!("3e8\r\n{}\r\n", "7".repeat(1000));
        client.write_all(format!("{head}{part}{part}0\r\n\r\n").as_bytes()).await.unwrap();
        let mut answer = String::new();
        let read = tokio::time::timeout(Duration::from_secs(10), client.read_to_string(&mut answer));
        read.await.expect("no answer").unwrap();
        assert!(answer.starts_with("HTTP/1.1 422"), "{answer}");
        assert!(
            answer.contains("\"invalid\"") && answer.contains("packet 9 is beyond the end of the file"),
            "{answer}"
        );
    }
    let (_, queue) = server.get("/uplink").await;
    assert_eq!(queue["files"], json!([]), "a refused upload is in the queue");
    assert_eq!(server.sent().len(), before, "a refused upload put packets on the link");
    // The last packet of the file is one of the file, also when it is not whole.
    assert_eq!(
        server.upload(&[("name", "b.bin"), ("destination", "/flight/b.bin"), ("packets", "8")], &content).await.0,
        200
    );
    wait_for!("b.bin to end", (server.uplink("b.bin").await["state"] == "sent").then_some(()));
    assert_eq!(server.uplink("b.bin").await["done"], json!(2000));
}

/// FIL-1 against a flight side that reads: cancel one file, pause during another, a cancel packet by
/// hand, and a list of packets. What is checked is what went on the link.
#[tokio::test]
async fn cancel_pause_and_a_list_of_packets_put_the_expected_packets_on_the_link() {
    let server = Server::start("control", &[("cooldown", "0.02")]).await;
    let cancels = || {
        server
            .sent()
            .iter()
            .filter(|p| p[0] == 3)
            .map(|p| u32::from_be_bytes(p[1..5].try_into().unwrap()))
            .collect::<Vec<_>>()
    };
    // A cancel packet sent by hand has packet index 0, whatever went before.
    let by_hand = |count: usize| {
        let server = &server;
        async move {
            let (status, answer) = server.post("/uplink/cancel-packet").await;
            assert_eq!((status, &answer["sequence"]), (200, &json!(0)));
            wait_for!("the cancel packet", (cancels().len() == count).then_some(()));
            assert_eq!(cancels().last(), Some(&0));
        }
    };
    by_hand(1).await;

    assert_eq!(server.post("/uplink/pause").await.0, 200);
    for (name, size) in [("a.bin", 50_000), ("b.bin", 50_000), ("c.bin", 600)] {
        let destination = format!("/flight/{name}");
        assert_eq!(server.upload(&[("name", name), ("destination", &destination)], &vec![7; size]).await.0, 200);
    }
    assert_eq!(server.post("/uplink/resume").await.0, 200);
    wait_for!("a.bin to start", (server.uplink("a.bin").await["done"].as_u64() > Some(0)).then_some(()));
    // Refused while a file is being sent: the flight side would drop the rest of it.
    assert_eq!(server.post("/uplink/cancel-packet").await.0, 409);
    assert_eq!(cancels().len(), 1);
    let id = server.uplink("a.bin").await["id"].as_str().unwrap().to_string();
    assert_eq!(server.post(&format!("/uplink/{id}/cancel")).await.0, 200);
    wait_for!("a.bin to be canceled", (server.uplink("a.bin").await["state"] == "canceled").then_some(()));
    wait_for!("b.bin to start", (server.uplink("b.bin").await["done"].as_u64() > Some(0)).then_some(()));
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    wait_for!("b.bin to be canceled", (server.uplink("b.bin").await["state"] == "canceled").then_some(()));
    // Each ended with a cancel packet on the link that carries its packet index; the next file waits.
    wait_for!("the cancel packets of the two files", (cancels().len() == 3).then_some(()));
    assert!(cancels()[1] > 0 && cancels()[2] > 0, "{:?}", cancels());
    let (_, queue) = server.get("/uplink").await;
    assert_eq!((&queue["paused"], &server.uplink("c.bin").await["state"]), (&json!(true), &json!("queued")));
    by_hand(4).await;

    assert_eq!(server.post("/uplink/resume").await.0, 200);
    wait_for!("c.bin to end", (server.uplink("c.bin").await["state"] == "sent").then_some(()));
    let sent = server.sent();
    let kinds: Vec<u8> = sent.iter().map(|p| p[0]).collect();
    let count = |kind: u8| kinds.iter().filter(|k| **k == kind).count();
    assert_eq!((count(0), count(3), count(2)), (3, 4, 1), "{kinds:?}");
    // c.bin: start, three data packets of 256, 256 and 88 bytes, end; numbered from 0.
    let last: Vec<&Vec<u8>> = sent.iter().rev().take(5).rev().collect();
    assert_eq!(last.iter().map(|p| p[0]).collect::<Vec<_>>(), [0, 1, 1, 1, 2]);
    assert_eq!(
        last.iter().map(|p| u32::from_be_bytes(p[1..5].try_into().unwrap())).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4]
    );
    assert_eq!(last[1..4].iter().map(|p| p.len() - 11).collect::<Vec<_>>(), [256, 256, 88]);
    by_hand(5).await;

    // A list of data packets, numbered from 1: packet `n` is the chunk at `(n - 1) * 256`, in the order
    // of the sorted list. A list that names a packet beyond the end of the file is refused
    // (`a_list_of_packets_that_reaches_beyond_the_file_is_refused`).
    let selected: Vec<u8> = (0..2000u32).map(|n| (n * 7 % 251) as u8).collect();
    for (number, (packets, typed)) in
        [(vec![1, 3, 8], "8, 1,3,3"), (vec![2, 7, 3], "2,7,3"), (vec![8], "8")].into_iter().enumerate()
    {
        let before = server.sent().len();
        let destination = format!("/flight/s{number}.bin");
        let query = [("name", "s.bin"), ("destination", destination.as_str()), ("packets", typed)];
        assert_eq!(server.upload(&query, &selected).await.0, 200);
        wait_for!(
            "s.bin to end",
            (server.uplink("s.bin").await["destination"] == destination.as_str()
                && server.uplink("s.bin").await["state"] == "sent")
                .then_some(())
        );
        let sent = server.sent()[before..].to_vec();
        let mut sorted = packets.clone();
        sorted.sort();
        let wanted: Vec<(u32, &[u8])> = sorted
            .iter()
            .map(|n| (n - 1) * 256)
            .take_while(|offset| *offset < selected.len())
            .map(|offset| (offset as u32, &selected[offset..selected.len().min(offset + 256)]))
            .collect();
        let kinds: Vec<u8> = sent.iter().map(|p| p[0]).collect();
        assert_eq!(kinds, [vec![0], vec![1; wanted.len()], vec![2]].concat(), "{typed}");
        let chunks: Vec<(u32, &[u8])> = sent[1..sent.len() - 1]
            .iter()
            .map(|p| (u32::from_be_bytes(p[5..9].try_into().unwrap()), &p[11..]))
            .collect();
        assert_eq!(chunks, wanted, "{typed}");
        let sum = checksum(&wanted.iter().map(|(_, chunk)| *chunk).collect::<Vec<_>>());
        assert_eq!(sent.last().unwrap()[5..9], sum.to_be_bytes(), "{typed}");
        assert_eq!(server.uplink("s.bin").await["packets"], json!(sorted), "{typed}");
        // The whole list was sent: the progress of the transfer is its size.
        assert_eq!(server.uplink("s.bin").await["done"], json!(selected.len()), "{typed}");
    }
    // No file content is in the record store, and each progress record has its entity.
    assert!(server.gds.records(&["fprime.file.packet"]).await.is_empty());
    let progress = server.gds.records(&["fprime.file.uplink"]).await;
    assert!(!progress.is_empty() && progress.iter().all(|r| r.entity.is_some()));
    server.healthy();
}

/// A transfer the flight side forges: a start packet that announces the largest file and a few bytes
/// near its end. The ground neither reads the hole back to check it nor holds it to serve it, what is
/// left of a transfer is never served, and a link where the file goes is not written through.
#[tokio::test]
async fn a_huge_sparse_downlink_costs_what_was_sent_and_a_part_is_neither_followed_nor_served() {
    let server = Server::start("huge", &[]).await;
    let downlink = server.store.join("downlink");
    std::fs::create_dir_all(&downlink).unwrap();
    // Another user of the machine put a link where the file is written.
    let victim = server.store.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    let partial = downlink.join(".partial");
    std::fs::create_dir_all(&partial).unwrap();
    std::os::unix::fs::symlink(&victim, partial.join("huge.bin")).unwrap();

    let (size, tail) = (u32::MAX, b"tail");
    let at = size - 7; // a multiple of 4: the checksum of the file is that of these bytes
    let mut last = end(2, &[tail]);
    for packet in [start(0, size, b"s", b"huge.bin"), data(1, at, tail)] {
        server.gds.receive(&packet).await;
    }
    wait_for!("the data", server.downlinks().await.into_iter().find(|t| t["done"] == u64::from(at) + 4));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert!(!std::fs::symlink_metadata(partial.join("huge.bin")).unwrap().is_symlink());
    // In progress: the file is there, and is neither listed nor served.
    let (_, listing) = server.get("/downlink").await;
    assert_eq!(listing["files"], json!([]));
    for path in ["/downlink/huge.bin", "/downlink/.partial", "/downlink/.partial%2Fhuge.bin"] {
        assert_eq!(server.get(path).await.0, 404, "{path}");
    }

    server.gds.receive(&last).await;
    let ended = wait_for!("the end", server.downlinks().await.into_iter().find(|t| t["state"] != "transferring"));
    assert_eq!((&ended["state"], &ended["reason"]), (&json!("finished"), &Value::Null));
    // Served as it is read: the length is known and nothing of it is held.
    let response = server.http.get(format!("{}/downlink/huge.bin", server.api)).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.content_length(), Some(u64::from(at) + 4));
    drop(response);

    // Bytes before those written and bytes written twice: the checksum stays that of the file, and the
    // file is not read back to find it.
    let (first, again) = (b"head", b"TAIL");
    let packets = [start(0, size, b"s", b"back.bin"), data(1, at, tail), data(2, 0, first), data(3, at, again)];
    for packet in packets.iter().chain([&end(4, &[first, again])]) {
        server.gds.receive(packet).await;
    }
    let back = wait_for!("the file written backwards", {
        server.downlinks().await.into_iter().find(|t| t["name"] == "back.bin" && t["state"] != "transferring")
    });
    assert_eq!((&back["state"], &back["reason"]), (&json!("finished"), &Value::Null));

    // A byte written twice with a wrong checksum is still found.
    last.truncate(last.len() - 4);
    last.extend(1u32.to_be_bytes());
    for packet in [start(0, 8, b"s", b"twice.bin"), data(1, 0, tail), data(2, 0, tail), last] {
        server.gds.receive(&packet).await;
    }
    let twice = wait_for!("the second", {
        server.downlinks().await.into_iter().find(|t| t["destination"] == "twice.bin" && t["state"] == "failed")
    });
    assert!(twice["reason"].as_str().unwrap().contains("checksum"), "{twice}");
    server.healthy();
}

/// The time between two packets does not delay a cancel or a pause.
/// File packets: the events of the flight side name the destination only, so a second file for a destination
/// waits until the first one is settled, and each takes its outcome from its own events.
#[tokio::test]
async fn a_second_uplink_to_a_destination_waits_for_the_outcome_of_the_first() {
    let server = Server::start("same", &[("cooldown", "0.001")]).await;
    let count = |kind: u8| server.sent().iter().filter(|p| p[0] == kind).count();
    let received = || async {
        let args = json!({"fileName": "/flight/same.bin"});
        let name = "FileHandling.fileUplink.FileReceived";
        let body = json!({"name": name, "severity": "ACTIVITY_HI", "args": args, "display_text": "text"});
        let record = groundkit_core::NewRecord::new("fprime.event", body);
        server.gds.context("events").records.publish(record).await.unwrap();
    };
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    for name in ["a.bin", "b.bin"] {
        assert_eq!(server.upload(&[("name", name), ("destination", "/flight/same.bin")], &[7; 300]).await.0, 200);
    }
    assert_eq!(server.post("/uplink/resume").await.0, 200);
    wait_for!("the end packet of a.bin", (count(2) == 1).then_some(()));
    // Nothing of b.bin is sent while the flight side has not answered for a.bin.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((count(0), &server.uplink("b.bin").await["state"]), (1, &json!("queued")));
    received().await;
    wait_for!("a.bin to be confirmed", (server.uplink("a.bin").await["state"] == "finished").then_some(()));
    // The event was of a.bin: b.bin goes up next, and without an event of its own it is not confirmed.
    wait_for!("b.bin to end", (server.uplink("b.bin").await["state"] == "sent").then_some(()));
    assert_eq!((count(0), count(2)), (2, 2));
    server.healthy();
}

/// File packets: a file that ended `sent` is owed one `FileReceived`. The one that comes after the end packet
/// of the next file to that destination is not taken for that file: the refusal that follows it fails it.
#[tokio::test]
async fn the_late_receipt_of_a_file_that_ended_sent_does_not_confirm_the_next_file_to_that_destination() {
    let server = Server::start("late-receipt", &[("cooldown", "0.001")]).await;
    let ends = || server.types().iter().filter(|kind| **kind == 2).count();
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "same.bin")], &[7; 300]).await.0, 200);
    assert_eq!(server.ended("a.bin").await["state"], "sent");
    assert_eq!(server.upload(&[("name", "b.bin"), ("destination", "same.bin")], &[7; 300]).await.0, 200);
    wait_for!("the end packet of b.bin", (ends() == 2).then_some(()));
    // What Ref reports when a data packet of b.bin was lost and the receipt of a.bin was late.
    server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": "same.bin"})).await;
    server.uplink_event("BadChecksum", "WARNING_HI", json!({"fileName": "same.bin", "computed": 1, "read": 2})).await;
    let b = server.ended("b.bin").await;
    assert_eq!(b["state"], "failed", "{b}");
    assert!(b["reason"].as_str().unwrap().contains("BadChecksum"), "{b}");
    assert_eq!(server.uplink("a.bin").await["state"], "sent");
    server.healthy();
}

/// The late receipt of a file names its destination: it says nothing of a file sent to another one, and the
/// one that comes while the next file to its destination is still being sent leaves that file its own.
#[tokio::test]
async fn a_late_receipt_leaves_a_file_to_another_destination_and_a_file_still_being_sent_their_own() {
    let server = Server::start("late-other", &[("cooldown", "0.001")]).await;
    let count = |kind: u8| server.types().iter().filter(|sent| **sent == kind).count();
    let received = |file: &'static str| server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": file}));
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "first.bin")], &[7; 300]).await.0, 200);
    assert_eq!(server.ended("a.bin").await["state"], "sent");
    assert_eq!(server.upload(&[("name", "b.bin"), ("destination", "second.bin")], &[7; 300]).await.0, 200);
    wait_for!("the end packet of b.bin", (count(2) == 2).then_some(()));
    received("first.bin").await;
    received("second.bin").await;
    assert_eq!(server.ended("b.bin").await["state"], "finished");
    // The receipt of c.bin comes while d.bin is sent to the same destination; d.bin is confirmed by its own.
    assert_eq!(server.upload(&[("name", "c.bin"), ("destination", "third.bin")], &[7; 300]).await.0, 200);
    assert_eq!(server.ended("c.bin").await["state"], "sent");
    let slow = [("name", "d.bin"), ("destination", "third.bin"), ("cooldown", "0.05")];
    assert_eq!(server.upload(&slow, &[7; 3000]).await.0, 200);
    wait_for!("the start packet of d.bin", (count(0) == 4).then_some(()));
    received("third.bin").await;
    wait_for!("the end packet of d.bin", (count(2) == 4).then_some(()));
    assert_eq!(server.uplink("d.bin").await["state"], "transferring");
    received("third.bin").await;
    assert_eq!(server.ended("d.bin").await["state"], "finished");
    server.healthy();
}

/// What the rule of the owed receipt gives up: when the receipt of the first file never comes, the receipt of
/// the next file to that destination is taken for it, and that file ends `sent`, not `finished`.
#[tokio::test]
async fn a_receipt_lost_for_good_leaves_the_next_file_to_that_destination_sent() {
    let server = Server::start("lost-receipt", &[("cooldown", "0.001")]).await;
    let ends = || server.types().iter().filter(|kind| **kind == 2).count();
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "same.bin")], &[7; 300]).await.0, 200);
    assert_eq!(server.ended("a.bin").await["state"], "sent");
    assert_eq!(server.upload(&[("name", "b.bin"), ("destination", "same.bin")], &[7; 300]).await.0, 200);
    wait_for!("the end packet of b.bin", (ends() == 2).then_some(()));
    server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": "same.bin"})).await;
    let b = server.ended("b.bin").await;
    assert_eq!(b["state"], "sent", "{b}");
    assert_eq!(server.uplink("a.bin").await["state"], "sent");
    server.healthy();
}

/// A refusal that comes after the receipt of a file, within the time its answer is waited for, fails the file:
/// one that names it, and one that names no file while no later file has started.
#[tokio::test]
async fn a_refusal_after_the_receipt_of_a_file_fails_it() {
    let server = Server::start("refused-after", &[("cooldown", "0.001")]).await;
    let count = |kind: u8| server.types().iter().filter(|sent| **sent == kind).count();
    let received = |file: &'static str| server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": file}));
    let state = |name: &'static str| async { server.uplink(name).await["state"].clone() };
    for (name, refusal, args) in [
        ("a.bin", "BadChecksum", json!({"fileName": "a.bin", "computed": 1, "read": 2})),
        ("b.bin", "PacketOutOfOrder", json!({"packetIndex": 26, "prevPacketIndex": 24})),
    ] {
        assert_eq!(server.upload(&[("name", name), ("destination", name)], &[7; 300]).await.0, 200);
        let ends = count(2) + 1;
        wait_for!("its end packet", (count(2) == ends).then_some(()));
        received(name).await;
        wait_for!("the file to be confirmed", (state(name).await == "finished").then_some(()));
        server.uplink_event(refusal, "WARNING_HI", args).await;
        wait_for!("the file to fail", (state(name).await == "failed").then_some(()));
        let reason = server.uplink(name).await["reason"].clone();
        assert!(reason.as_str().unwrap().contains(refusal), "{reason}");
    }
    // A refusal that names another file, or names none once the next file has started, is not of this one.
    assert_eq!(server.upload(&[("name", "c.bin"), ("destination", "c.bin")], &[7; 300]).await.0, 200);
    wait_for!("the end packet of c.bin", (count(2) == 3).then_some(()));
    received("c.bin").await;
    wait_for!("c.bin to be confirmed", (state("c.bin").await == "finished").then_some(()));
    server.uplink_event("BadChecksum", "WARNING_HI", json!({"fileName": "other.bin"})).await;
    let slow = [("name", "d.bin"), ("destination", "d.bin"), ("cooldown", "0.05")];
    assert_eq!(server.upload(&slow, &[7; 3000]).await.0, 200);
    wait_for!("the start packet of d.bin", (count(0) == 4).then_some(()));
    server.uplink_event("PacketOutOfOrder", "WARNING_HI", json!({"packetIndex": 3, "prevPacketIndex": 1})).await;
    assert_eq!(server.ended("d.bin").await["state"], "failed");
    assert_eq!(state("c.bin").await, "finished");
    server.healthy();
}

#[tokio::test]
async fn a_cancel_and_a_pause_do_not_wait_for_the_cooldown() {
    let server = Server::start("cooldown", &[("cooldown", "60")]).await;
    for name in ["a.bin", "b.bin"] {
        assert_eq!(server.upload(&[("name", name), ("destination", name)], &[7; 600]).await.0, 200);
    }
    wait_for!("a.bin to start", (server.uplink("a.bin").await["state"] == "transferring").then_some(()));
    let id = server.uplink("a.bin").await["id"].as_str().unwrap().to_string();
    assert_eq!(server.post(&format!("/uplink/{id}/cancel")).await.0, 200);
    wait_for!("a.bin to be canceled", (server.uplink("a.bin").await["state"] == "canceled").then_some(()));
    wait_for!("b.bin to start", (server.uplink("b.bin").await["state"] == "transferring").then_some(()));
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    wait_for!("b.bin to be canceled", (server.uplink("b.bin").await["state"] == "canceled").then_some(()));
    // An upload that names its own time between packets is sent with it: at once, behind a queue that is not.
    let queue = server.get("/uplink").await.1;
    assert_eq!((&queue["cooldown"], &queue["max_cooldown"]), (&json!(60.0), &json!(60.0)));
    assert_eq!(server.post("/uplink/resume").await.0, 200);
    assert_eq!(server.upload(&[("name", "e.bin"), ("destination", "e"), ("cooldown", "0")], &[7; 600]).await.0, 200);
    wait_for!("e.bin to be sent", Some(server.uplink("e.bin").await).filter(|t| !t["ended"].is_null()).map(|_| ()));
    // Every packet of it has left: nothing is left to cancel.
    assert_eq!(
        server.post(&format!("/uplink/{}/cancel", server.uplink("e.bin").await["id"].as_str().unwrap())).await.0,
        409
    );
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    let (status, message) = server.upload(&[("name", "c.bin"), ("destination", "c"), ("cooldown", "60.5")], b"x").await;
    assert!(status == 422 && message.as_str().unwrap().contains("cooldown"), "{status} {message}");
    // Nor does the stop of the GDS: the uplink ends the file itself, it is not left to be aborted.
    assert_eq!(server.post("/uplink/resume").await.0, 200);
    assert_eq!(server.upload(&[("name", "d.bin"), ("destination", "d.bin")], &[7; 600]).await.0, 200);
    wait_for!("d.bin to start", (server.uplink("d.bin").await["state"] == "transferring").then_some(()));
    server.gds.core.stop().await.unwrap();
    assert_eq!(server.uplink("d.bin").await["state"], "canceled");
    server.healthy();
}

/// An upload whose content ends after the GDS was told to stop is refused: the GDS still answers its open
/// requests then, and a file queued now would be answered `queued` and dropped by the stop.
#[tokio::test]
async fn an_upload_that_ends_after_the_gds_was_told_to_stop_is_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = Server::start("told-to-stop", &[]).await;
    let address = server.api.strip_prefix("http://").unwrap().split('/').next().unwrap().to_string();
    let mut client = tokio::net::TcpStream::connect(&address).await.unwrap();
    let head = format!(
        "POST /api/v1/files/uplink?name=late.bin&destination=late.bin HTTP/1.1\r\nHost: {address}\r\nContent-Length: 4000\r\nConnection: close\r\n\r\n"
    );
    client.write_all(head.as_bytes()).await.unwrap();
    client.write_all(&[7; 2000]).await.unwrap();
    wait_for!("the copy to begin", (names(&server.store.join("uplink")).len() == 1).then_some(()));
    server.gds.core.stopping();
    client.write_all(&[7; 2000]).await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(15), client.read_to_string(&mut answer))
        .await
        .expect("an answer")
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 503") && answer.contains("\"stopped\""), "{answer}");
    assert!(names(&server.store.join("uplink")).is_empty());
    assert_eq!(server.get("/uplink").await.1["files"], json!([]));
    assert!(server.gds.records(&["fprime.file.uplink"]).await.is_empty());
    assert!(server.sent().is_empty());
    server.healthy();
}

/// A stop of the GDS cancels the file being sent and sends nothing of the files that wait: a start packet,
/// or a Metadata PDU, would have the flight side empty a destination it already holds.
#[tokio::test]
async fn a_stop_sends_nothing_of_the_uplinks_that_wait() {
    for protocol in ["cfdp", "fprime"] {
        let server = Server::start(&format!("stop-{protocol}"), &[("protocol", protocol), ("cooldown", "60")]).await;
        let waiting = ["w1.bin", "w2.bin", "w3.bin", "w4.bin"];
        for name in ["a.bin"].iter().chain(&waiting) {
            assert_eq!(server.upload(&[("name", name), ("destination", name)], &[7; 600]).await.0, 200);
        }
        wait_for!("a.bin to start", (server.sent().len() == 1).then_some(()));
        server.gds.core.stop().await.unwrap();
        assert_eq!(server.uplink("a.bin").await["state"], "canceled", "{protocol}");
        for name in waiting {
            assert_eq!(server.uplink(name).await["state"], "queued", "{protocol}: {name}");
        }
        // The start of a.bin and its cancel, as a pause gives; in CFDP both of one transaction.
        let sent = server.sent();
        assert_eq!(sent.len(), 2, "{protocol}: {sent:?}");
        if protocol == "cfdp" {
            let sent = uplinked(&server);
            assert_eq!(sent[0].0, sent[1].0);
            assert!(matches!(sent[0].1, Pdu::Metadata { .. }), "{:?}", sent[0].1);
            assert!(matches!(sent[1].1, Pdu::Eof { condition: pdu::CANCELED, .. }), "{:?}", sent[1].1);
        } else {
            assert_eq!((sent[0][0], sent[1][0]), (0, 3), "{sent:?}");
        }
        server.healthy();
    }
}

impl Server {
    /// An event of `Svc.FileUplink`, as the events plugin would publish it.
    async fn uplink_event(&self, name: &str, severity: &str, args: Value) {
        let name = format!("FileHandling.fileUplink.{name}");
        let body = json!({"name": name, "severity": severity, "args": args, "display_text": name});
        let record = groundkit_core::NewRecord::new("fprime.event", body);
        self.gds.context("events").records.publish(record).await.unwrap();
    }

    /// Wait for the newest uplink named `name` to end, and return it.
    async fn ended(&self, name: &str) -> Value {
        let going = ["queued", "transferring", "null"];
        wait_for!(
            format!("{name} to end"),
            Some(self.uplink(name).await).filter(|t| !going.contains(&t["state"].as_str().unwrap_or("null")))
        )
    }

    /// The types of the file packets on the link: 0 start, 1 data, 2 end, 3 cancel.
    fn types(&self) -> Vec<u8> {
        self.sent().iter().map(|p| p[0]).collect()
    }
}

/// `Svc.FileUplink` warns `InvalidReceiveMode` for a start packet that comes while it holds a file left
/// unfinished, and receives the new file: the warning does not end the uplink.
#[tokio::test]
async fn a_start_packet_the_flight_side_warns_about_and_accepts_does_not_fail_the_uplink() {
    let server = Server::start("warned-start", &[("cooldown", "0.02")]).await;
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "a.bin")], &[7; 5000]).await.0, 200);
    wait_for!("the start packet", (!server.sent().is_empty()).then_some(()));
    // Ref: "Packet type 0 received in mode 1".
    server.uplink_event("InvalidReceiveMode", "WARNING_HI", json!({"packetType": 0, "mode": 1})).await;
    wait_for!("the uplink to stop or reach its end packet", {
        let ended = server.uplink("a.bin").await["state"] != "transferring";
        (ended || server.types().contains(&2)).then_some(())
    });
    server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": "a.bin"})).await;
    let ended = server.ended("a.bin").await;
    assert_eq!(ended["state"], "finished", "{ended}");
    assert_eq!(server.types(), [vec![0], vec![1; 5000usize.div_ceil(256)], vec![2]].concat());
    server.healthy();
}

/// Once its last packet is sent an uplink cannot be canceled: the cancel is refused and says so, and the
/// uplink ends by the answer of the flight side as if nothing had been asked.
#[tokio::test]
async fn a_cancel_after_the_last_packet_is_refused() {
    let server = Server::start("cancel-late", &[("cooldown", "0")]).await;
    let (_, queued) = server.upload(&[("name", "late.bin"), ("destination", "/late.bin")], &[1; 10]).await;
    wait_for!("the uplink to wait for its answer", {
        let waiting = server.uplink("late.bin").await;
        (waiting["state"] == "transferring" && !waiting["ended"].is_null()).then_some(())
    });
    let (status, answer) = server.post(&format!("/uplink/{}/cancel", queued["id"].as_str().unwrap())).await;
    assert_eq!(status, 409, "{answer}");
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(message.contains("every packet is sent"), "{message}");
    let ended = server.ended("late.bin").await;
    assert_eq!(ended["state"], "sent", "{ended}");
    assert_eq!(server.types(), [0, 1, 2], "a packet followed the end packet");
    server.healthy();
}

/// An uplink the ground gives up while its data is sent ends with a cancel packet: without one
/// `Svc.FileUplink` keeps the file open and warns about the next start packet.
#[tokio::test]
async fn an_uplink_given_up_while_data_is_sent_ends_with_a_cancel_packet() {
    let server = Server::start("given-up", &[("cooldown", "0.02")]).await;
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "a.bin")], &[7; 50_000]).await.0, 200);
    wait_for!("data to be sent", server.types().contains(&1).then_some(()));
    server.uplink_event("PacketOutOfOrder", "WARNING_HI", json!({"packetIndex": 3, "lastPacketIndex": 1})).await;
    let ended = server.ended("a.bin").await;
    assert_eq!(ended["state"], "failed", "{ended}");
    assert_eq!(server.types().last(), Some(&3), "the last packet on the link is not a cancel packet");
    server.healthy();
}

/// The events about a file the flight side refused come after its last packet has left. The next file
/// of the queue waits for them, and for the answer to the cancel packet that follows them: none of them
/// is taken for a refusal of that next file. The events are those of Ref for a destination it cannot open.
#[tokio::test]
async fn the_late_refusals_of_one_file_do_not_fail_the_next_file_of_the_queue() {
    let server = Server::start("late-refusals", &[("cooldown", "0.02")]).await;
    assert_eq!(server.upload(&[("name", "bad.bin"), ("destination", "/nope/bad.bin")], &[7; 600]).await.0, 200);
    wait_for!("bad.bin to be sent", server.types().contains(&2).then_some(()));
    assert_eq!(server.upload(&[("name", "good.bin"), ("destination", "good.bin")], &[7; 5000]).await.0, 200);
    server.uplink_event("FileOpenError", "WARNING_HI", json!({"fileName": "/nope/bad.bin"})).await;
    for packet_type in [1, 1, 1, 2] {
        server.uplink_event("InvalidReceiveMode", "WARNING_HI", json!({"packetType": packet_type, "mode": 0})).await;
    }
    server.uplink_event("UplinkCanceled", "ACTIVITY_HI", json!({})).await;
    let bad = server.ended("bad.bin").await;
    assert_eq!(bad["state"], "failed", "{bad}");
    wait_for!("good.bin to stop or reach its end packet", {
        let state = server.uplink("good.bin").await["state"].clone();
        let ended = state != "queued" && state != "transferring";
        (ended || server.types().iter().filter(|kind| **kind == 2).count() == 2).then_some(())
    });
    server.uplink_event("FileReceived", "ACTIVITY_HI", json!({"fileName": "good.bin"})).await;
    let good = server.ended("good.bin").await;
    assert_eq!(good["state"], "finished", "{good}");
    // bad.bin whole, the cancel packet, and only then good.bin.
    let good_packets = [vec![0], vec![1; 5000usize.div_ceil(256)], vec![2]].concat();
    assert_eq!(server.types(), [vec![0, 1, 1, 1, 2, 3], good_packets].concat());
    server.healthy();
}

/// The largest packet number the route takes is refused as any other number beyond the end of the file is:
/// nothing is sent, and the GDS goes on.
#[tokio::test]
async fn the_largest_packet_number_is_refused_as_any_number_beyond_the_end_of_the_file() {
    let server = Server::start("largest-packet", &[("cooldown", "0")]).await;
    for (destination, packets, beyond) in
        [("/near.bin", "2,999", "999"), ("/far.bin", "2,18446744073709551615", "18446744073709551615")]
    {
        let before = server.sent().len();
        let query = [("name", "a.bin"), ("destination", destination), ("packets", packets)];
        let (status, answer) = server.upload(&query, &[7; 3000]).await;
        let refusal = format!(
            "packets: packet {beyond} is beyond the end of the file: 3000 bytes are 12 data packets of 256 bytes"
        );
        assert_eq!((status, answer), (422, json!(refusal)), "{packets}");
        assert_eq!(server.uplink("a.bin").await, Value::Null, "{packets}");
        assert_eq!(server.sent().len(), before, "{packets}");
    }
    // The packets before the end of the file still go, then the end packet.
    let before = server.sent().len();
    let query = [("name", "a.bin"), ("destination", "/last.bin"), ("packets", "2,12")];
    assert_eq!(server.upload(&query, &[7; 3000]).await.0, 200);
    wait_for!("/last.bin to end", (server.uplink("a.bin").await["state"] == "sent").then_some(()));
    assert_eq!(server.types()[before..], [0, 1, 1, 2]);
    server.healthy();
}

/// The content of an upload goes to its staged copy as it arrives, and a transfer is in the queue only
/// once that copy is whole: an upload that stops, is too large or cannot be staged leaves nothing.
#[tokio::test]
async fn an_upload_that_does_not_end_well_leaves_no_file_and_no_transfer() {
    use tokio::io::AsyncWriteExt;
    let server = Server::start("staging", &[("max-upload-bytes", "100")]).await;
    let staging = server.store.join("uplink");
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    let empty = || async {
        let (_, queue) = server.get("/uplink").await;
        (queue["files"] == json!([]) && names(&staging).is_empty()).then_some(())
    };

    // Half of a file, then the client goes away.
    let address = server.api.strip_prefix("http://").unwrap().split('/').next().unwrap().to_string();
    let mut client = tokio::net::TcpStream::connect(&address).await.unwrap();
    let head = format!(
        "POST /api/v1/files/uplink?name=a.bin&destination=a.bin HTTP/1.1\r\nHost: {address}\r\nContent-Length: 80\r\n\r\n"
    );
    client.write_all(&[head.as_bytes(), &[7; 40]].concat()).await.unwrap();
    wait_for!("the half on the disk", {
        let staged = names(&staging);
        staged.first().filter(|name| std::fs::metadata(staging.join(name)).unwrap().len() == 40).map(|_| ())
    });
    assert_eq!(server.get("/uplink").await.1["files"], json!([]));
    drop(client);
    wait_for!("the half to be removed", empty().await);

    let (status, message) = server.upload(&[("name", "a.bin"), ("destination", "a.bin")], &[7; 101]).await;
    assert!(status == 413 && message.as_str().unwrap().contains("100 bytes"), "{status} {message}");
    wait_for!("nothing of the large file", empty().await);
    // A file announced as too large is refused before any of it is read: nothing was staged.
    assert_eq!(server.announce(5000).await, "HTTP/1.1 413");
    assert!(names(&staging).is_empty());

    // The directory cannot be written: refused, and no transfer was ever in the queue.
    std::fs::remove_dir(&staging).unwrap();
    std::fs::write(&staging, "a file").unwrap();
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "a.bin")], b"content").await.0, 500);
    assert_eq!(server.get("/uplink").await.1["files"], json!([]));
    assert!(server.gds.records(&["fprime.file.uplink"]).await.is_empty());
    server.healthy();
}

/// The queue is not kept from one run to the next: the copy of an upload that still waits when the GDS
/// stops is removed, and an upload that ends after that is refused.
#[tokio::test]
async fn an_upload_that_waits_when_the_gds_stops_leaves_no_copy() {
    let server = Server::start("stopped-upload", &[]).await;
    assert_eq!(server.post("/uplink/pause").await.0, 200);
    let upload = || server.upload(&[("name", "a.bin"), ("destination", "/a.bin")], &[7; 3000]);
    let (status, answer) = upload().await;
    assert_eq!((status, answer["state"].as_str()), (200, Some("queued")), "{answer}");
    assert_eq!(names(&server.store.join("uplink")).len(), 1);
    server.gds.core.stop().await.unwrap();
    assert_eq!(names(&server.store.join("uplink")), Vec::<String>::new());
    let (status, message) = upload().await;
    assert!(status == 503 && message.as_str().unwrap().contains("has stopped"), "{status} {message}");
    assert_eq!(names(&server.store.join("uplink")), Vec::<String>::new());
}

/// A client sends the whole file before it reads the answer. A refusal is answered at once, and what
/// the client still sends is read: the connection is not closed under it, and serves the next request.
#[tokio::test]
async fn a_refused_upload_is_read_to_its_end_and_the_connection_stays_open() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = Server::start("refused", &[("max-upload-bytes", "100")]).await;
    let address = server.api.strip_prefix("http://").unwrap().split('/').next().unwrap().to_string();
    let mut client = tokio::net::TcpStream::connect(&address).await.unwrap();
    // More than the buffers of both ends of the connection hold.
    let content = vec![7; 16 << 20];
    let head = format!(
        "POST /api/v1/files/uplink?name=a.bin&destination=a.bin HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\n\r\n",
        content.len()
    );
    client.write_all(head.as_bytes()).await.unwrap();
    client.write_all(&content).await.expect("the file is read to its end");
    client.write_all(format!("GET /api/v1/files/uplink HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes()).await.unwrap();
    let mut answers = Vec::new();
    let both = async {
        while !String::from_utf8_lossy(&answers).contains("\"paused\"") {
            let mut part = [0; 4096];
            match client.read(&mut part).await {
                Ok(read) if read > 0 => answers.extend_from_slice(&part[..read]),
                _ => break,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), both).await.expect("the connection answers");
    let answers = String::from_utf8_lossy(&answers);
    assert!(answers.starts_with("HTTP/1.1 413") && answers.contains("larger than 100 bytes"), "{answers}");
    assert!(answers.contains("HTTP/1.1 200") && answers.contains("\"paused\""), "{answers}");
    assert!(names(&server.store.join("uplink")).is_empty());
    server.healthy();
}

/// The files that wait to be sent are copies on the disk of the GDS: their number is bounded.
#[tokio::test]
async fn an_upload_is_refused_when_the_queue_is_full() {
    let server = Server::start("full", &[]).await;
    server.post("/uplink/pause").await;
    let upload = || server.upload(&[("name", "a.bin"), ("destination", "/a.bin")], b"content");
    for _ in 0..100 {
        assert_eq!(upload().await.0, 200);
    }
    let (status, message) = upload().await;
    assert_eq!(status, 429);
    assert!(message.as_str().unwrap().contains("100 files wait"), "{message}");
    assert_eq!(names(&server.store.join("uplink")).len(), 100);
    // One that is removed makes room.
    let id = server.uplink("a.bin").await["id"].as_str().unwrap().to_string();
    assert_eq!(server.post(&format!("/uplink/{id}/cancel")).await.0, 200);
    assert_eq!(upload().await.0, 200);
    server.healthy();
}

/// So is their size, and a file announced as more than the room left is refused before any of it is read.
#[tokio::test]
async fn an_upload_announced_as_more_than_the_queue_has_room_for_is_refused_at_once() {
    let room = 1 << 30;
    let server = Server::start("room", &[("max-upload-bytes", &room.to_string())]).await;
    server.post("/uplink/pause").await;
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "/a.bin")], b"content").await.0, 200);
    assert_eq!(server.announce(room).await, "HTTP/1.1 429");
    assert_eq!(names(&server.store.join("uplink")).len(), 1);
    assert_eq!(server.announce(room + 1).await, "HTTP/1.1 413");
    server.healthy();
}

// CFDP class 1 (`protocol = cfdp`): the test is `CfdpManager`.

use groundkit_files::cfdp::pdu::{self, Header, Pdu};

/// The flight side sends from entity 42 to the ground, entity 100.
fn flight(transaction: u64) -> Header {
    Header { source_entity: 42, destination_entity: 100, transaction, acknowledged: false }
}

/// A packet of the flight side: the packet type, then the PDU.
fn cfdp(transaction: u64, pdu: &Pdu, data: &[u8]) -> Vec<u8> {
    [&FILE_PACKET.to_be_bytes()[..], &pdu::encode(pdu::WIDTH, &flight(transaction), pdu, data).unwrap()].concat()
}

fn metadata(transaction: u64, size: u64, destination: &str) -> Vec<u8> {
    let pdu = Pdu::Metadata {
        size,
        source: "/flight/src.bin".into(),
        destination: destination.into(),
        modular_checksum: true,
    };
    cfdp(transaction, &pdu, &[])
}

fn file_data(transaction: u64, offset: u64, chunk: &[u8]) -> Vec<u8> {
    cfdp(transaction, &Pdu::FileData { offset, length: chunk.len() }, chunk)
}

fn eof(transaction: u64, chunks: &[&[u8]]) -> Vec<u8> {
    let size = chunks.concat().len() as u64;
    cfdp(transaction, &Pdu::Eof { condition: 0, checksum: checksum(chunks), size }, &[])
}

/// The packets of a file of `fixtures/cfdp`, as captured from `Ref` with `CfdpManager`.
fn captured(file: &str) -> Vec<Vec<u8>> {
    let bytes = fixture(file);
    let (mut packets, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let length = u16::from_be_bytes([bytes[at], bytes[at + 1]]) as usize;
        packets.push(bytes[at + 2..at + 2 + length].to_vec());
        at += 2 + length;
    }
    packets
}

/// The PDUs captured with `Ref`, those of `CfdpManager` and those written by the `spacepackets` of Python,
/// are read and written again to the byte: entity ids and sequence numbers of one byte.
#[test]
fn the_pdus_captured_with_ref_are_read_and_written_again_as_they_are() {
    let mut count = 0;
    for file in ["uplink/empty", "uplink/few", "uplink/segment", "uplink/segment-plus-1"].into_iter().chain([
        "downlink/few",
        "downlink/segment",
        "downlink/segment-plus-1",
        "downlink/large",
    ]) {
        for packet in captured(&format!("{file}.pdus")) {
            let (header, pdu) = pdu::decode(&packet[2..]).unwrap_or_else(|e| panic!("{file}: {e}"));
            let data = match pdu {
                Pdu::FileData { length, .. } => &packet[packet.len() - length..],
                _ => &[],
            };
            assert_eq!(pdu::encode(1, &header, &pdu, data).unwrap(), packet[2..], "{file}: {pdu:?}");
            count += 1;
        }
    }
    assert_eq!(count, (2 + 3 + 3 + 4) + (3 + 3 + 4 + 308));
}

fn fixture(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cfdp").join(file);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

impl Server {
    /// Wait for the downlink named `name` to reach `state`.
    async fn downlink(&self, name: &str, state: &str) -> Value {
        for _ in 0..3000 {
            let transfers = self.downlinks().await;
            if let Some(found) = transfers.into_iter().rev().find(|t| t["name"] == name && t["state"] == state) {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no {state} downlink named {name:?} in {:?}", self.downlinks().await);
    }

    /// Wait for a report of a problem or of a packet that was not decoded that holds `text`.
    async fn report(&self, text: &str) {
        for _ in 0..3000 {
            if self.reports().await.iter().any(|report| report.contains(text)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no report with {text:?} in {:?}", self.reports().await);
    }

    async fn reports(&self) -> Vec<String> {
        let reports = self.gds.records(&["fprime.file.problem", "gds.decode_error"]).await;
        reports.iter().map(|r| r.body.to_string()).collect()
    }
}

/// The files `Ref` sent, packet for packet as it sent them, are the files it had.
#[tokio::test]
async fn cfdp_downlinks_captured_from_ref_give_the_files_it_sent() {
    use sha2::Digest;
    let server = Server::start("cfdp-captured", &[("protocol", "cfdp")]).await;
    let sums = String::from_utf8(fixture("files.sha256")).unwrap();
    for (name, pdus) in [("few", 3), ("segment", 3), ("segment-plus-1", 4), ("large", 308)] {
        let packets = captured(&format!("downlink/{name}.pdus"));
        assert_eq!(packets.len(), pdus, "{name}");
        for packet in &packets {
            assert_eq!(packet[..2], FILE_PACKET.to_be_bytes());
            server.gds.receive(packet).await;
        }
        // `SendFile` named the destination `downlink/<name>.bin`.
        let kept = format!("downlink_{name}.bin");
        let transfer = server.downlink(&kept, "finished").await;
        let content = std::fs::read(server.store.join("downlink").join(&kept)).unwrap();
        assert_eq!((&transfer["size"], &transfer["done"]), (&json!(content.len()), &json!(content.len())));
        assert_eq!(transfer["source"], format!("{name}.bin"));
        let sum: String = sha2::Sha256::digest(&content).iter().map(|byte| format!("{byte:02x}")).collect();
        assert!(sums.contains(&format!("{sum}  {name}.bin")), "{name}: {sum}");
    }
    assert_eq!(server.reports().await, Vec::<String>::new());
    assert_eq!(names(&server.store.join("downlink/.partial")), Vec::<String>::new());
    assert!(server.gds.records(&["fprime.file.packet"]).await.is_empty());
    server.healthy();
}

/// FIL-2, FIL-3 over CFDP: PDUs lost, late, repeated or wrong, two files at once, and names and sizes
/// the flight side chooses.
#[tokio::test]
async fn cfdp_downlinks_with_pdus_lost_reordered_or_wrong_end_as_the_right_file_or_none() {
    let server = Server::start("cfdp-downlink", &[("protocol", "cfdp"), ("timeout", "1.5")]).await;
    let (a, b, c) = (&[b'A'; 300][..], &[b'B'; 300][..], &[b'C'; 77][..]);
    let whole = [a, b, c];
    let mut corrupt = b.to_vec();
    corrupt[0] = b'X';
    let cancel = cfdp(13, &Pdu::Eof { condition: pdu::CANCELED, checksum: 0, size: 300 }, &[]);
    let fault = cfdp(14, &Pdu::Eof { condition: 4, checksum: 0, size: 300 }, &[]);
    let wrong_size = cfdp(15, &Pdu::Eof { condition: 0, checksum: checksum(&whole), size: 600 }, &[]);
    let crc32 = Pdu::Metadata { size: 77, source: "s".into(), destination: "crc.bin".into(), modular_checksum: true };
    let mut crc32 = cfdp(16, &crc32, &[]);
    // The checksum type is the low half of the byte after the directive code: 3 is CRC-32.
    crc32[2 + 16 + 1] |= 3;
    let other = |code: u8| [&FILE_PACKET.to_be_bytes()[..], &[0x20, 0, 3, 0, 42, 30, 100, code, 0, 0]].concat();
    let elsewhere = Header { destination_entity: 101, ..flight(31) };
    let elsewhere = [
        &FILE_PACKET.to_be_bytes()[..],
        &pdu::encode(pdu::WIDTH, &elsewhere, &Pdu::FileData { offset: 0, length: 77 }, c).unwrap(),
    ]
    .concat();
    let class_2 = Header { acknowledged: true, ..flight(17) };
    let mut class_2 = pdu::encode(pdu::WIDTH, &class_2, &Pdu::FileData { offset: 0, length: 77 }, c).unwrap();
    // The transmission mode is bit 2 of the first byte: 0 is acknowledged.
    class_2[0] &= !0x04;
    let class_2 = [&FILE_PACKET.to_be_bytes()[..], &class_2].concat();
    type Case<'a> = (&'a str, Vec<Vec<u8>>, Option<(&'a str, &'a str)>, Option<&'a str>);
    let cases: Vec<Case> = vec![
        // (what, packets, the transfer expected and its state, text expected in a report or the reason)
        (
            "a good file",
            vec![
                metadata(1, 677, "good.bin"),
                file_data(1, 0, a),
                file_data(1, 300, b),
                file_data(1, 600, c),
                eof(1, &whole),
            ],
            Some(("good.bin", "finished")),
            None,
        ),
        (
            "data out of order, twice, and after the EOF PDU",
            vec![
                file_data(2, 300, b),
                metadata(2, 677, "order.bin"),
                file_data(2, 0, a),
                file_data(2, 0, a),
                eof(2, &whole),
                file_data(2, 600, c),
            ],
            Some(("order.bin", "finished")),
            None,
        ),
        (
            "no Metadata PDU",
            vec![file_data(3, 0, a), file_data(3, 300, b), file_data(3, 600, c), eof(3, &whole)],
            Some(("cfdp-42-3", "finished")),
            Some("no Metadata PDU was received"),
        ),
        ("a PDU after the end", vec![file_data(3, 0, a)], None, Some("a transfer that has ended")),
        ("an empty file", vec![metadata(4, 0, "empty.bin"), eof(4, &[])], Some(("empty.bin", "finished")), None),
        (
            "lost file data",
            vec![metadata(5, 677, "lost.bin"), file_data(5, 0, a), file_data(5, 600, c), eof(5, &whole)],
            Some(("lost.bin", "failed")),
            Some("file data was lost"),
        ),
        (
            "corrupted file data",
            vec![
                metadata(6, 677, "corrupt.bin"),
                file_data(6, 0, a),
                file_data(6, 300, &corrupt),
                file_data(6, 600, c),
                eof(6, &whole),
            ],
            Some(("corrupt.bin", "failed")),
            Some("file data was lost"),
        ),
        (
            "no EOF PDU",
            vec![metadata(7, 677, "eof.bin"), file_data(7, 0, a), file_data(7, 300, b), file_data(7, 600, c)],
            Some(("eof.bin", "failed")),
            Some("no EOF PDU"),
        ),
        (
            "two files at once",
            vec![
                metadata(8, 600, "one.bin"),
                metadata(9, 377, "two.bin"),
                file_data(8, 0, a),
                file_data(9, 0, a),
                file_data(9, 300, c),
                eof(9, &[a, c]),
                file_data(8, 300, b),
                eof(8, &[a, b]),
            ],
            Some(("one.bin", "finished")),
            None,
        ),
        // The same sequence number from another entity is another transfer.
        (
            "data past the file size",
            vec![metadata(10, 10, "past.bin"), file_data(10, 0, a)],
            Some(("past.bin", "failed")),
            Some("ends after the file size"),
        ),
        (
            "a Metadata PDU that says less than was received",
            vec![file_data(11, 0, a), metadata(11, 10, "less.bin")],
            Some(("less.bin", "failed")),
            Some("the Metadata PDU says 10 bytes"),
        ),
        (
            "an EOF PDU that says less than was received",
            vec![file_data(12, 0, a), file_data(12, 300, b), eof(12, &[a])],
            Some(("", "failed")),
            Some("the EOF PDU says 300 bytes"),
        ),
        (
            "a canceled file",
            vec![metadata(13, 300, "cancel.bin"), file_data(13, 0, a), cancel],
            Some(("cancel.bin", "canceled")),
            None,
        ),
        (
            "a fault of the flight side",
            vec![metadata(14, 300, "fault.bin"), file_data(14, 0, a), fault],
            Some(("fault.bin", "failed")),
            Some("CFDP condition code 4"),
        ),
        (
            "an EOF PDU of another size than the Metadata PDU",
            vec![
                metadata(15, 677, "size.bin"),
                file_data(15, 0, a),
                file_data(15, 300, b),
                file_data(15, 600, c),
                wrong_size,
            ],
            Some(("size.bin", "failed")),
            Some("the EOF PDU says 600 bytes, the Metadata PDU 677"),
        ),
        (
            "another checksum than the modular one",
            vec![crc32, file_data(16, 0, c), eof(16, &[c])],
            Some(("crc.bin", "failed")),
            Some("not the modular one"),
        ),
        ("a class 2 transfer", vec![class_2, eof(17, &[c])], Some(("", "failed")), Some("only class 1 is supported")),
        (
            "a name outside the storage",
            vec![metadata(20, 77, "../../../outside.bin"), file_data(20, 0, c), eof(20, &[c])],
            Some(("_.._.._.._outside.bin", "finished")),
            None,
        ),
        (
            "a name that is taken",
            vec![metadata(23, 77, "good.bin"), file_data(23, 0, c), eof(23, &[c])],
            Some(("good.bin.1", "finished")),
            None,
        ),
        ("an ACK PDU", vec![other(6)], None, Some("Ack PDU ignored: only class 1 is supported")),
        ("a NAK PDU", vec![other(8)], None, Some("Nak PDU ignored")),
        ("a Finished PDU", vec![other(5)], None, Some("Finished PDU ignored")),
        ("a Keep Alive PDU", vec![other(12)], None, Some("KeepAlive PDU ignored")),
        ("a Prompt PDU", vec![other(9)], None, Some("Prompt PDU ignored")),
        ("a PDU for another entity", vec![elsewhere], None, Some("for entity 101; this ground is entity 100")),
        ("an F Prime file packet", vec![start(0, 677, b"s", b"fprime.bin")], None, Some("CFDP PDU")),
        (
            "a packet type and nothing else",
            vec![FILE_PACKET.to_be_bytes().to_vec()],
            None,
            Some("0 bytes are no CFDP PDU"),
        ),
        (
            "a PDU and one more byte",
            vec![[metadata(24, 77, "more.bin"), vec![0]].concat()],
            None,
            Some("its length field says"),
        ),
    ];
    for (what, packets, expected, report) in cases {
        for packet in &packets {
            server.gds.receive(packet).await;
        }
        let mut reason = String::new();
        if let Some((name, state)) = expected {
            reason = server.downlink(name, state).await["reason"].to_string();
        }
        if let Some(report) = report.filter(|report| !reason.contains(report)) {
            server.report(report).await;
        }
        let ended_well = expected.is_none_or(|(_, state)| state == "finished" || state == "canceled");
        assert!(ended_well || reason != "null", "{what}: no reason");
        server.healthy();
    }
    server.downlink("two.bin", "finished").await;

    // Only a file that came whole has a name in the directory, and nothing is left of the others.
    let downlink = server.store.join("downlink");
    let expected: Vec<(&str, Vec<u8>)> = vec![
        ("_.._.._.._outside.bin", c.to_vec()),
        ("cfdp-42-3", whole.concat()),
        ("empty.bin", Vec::new()),
        ("good.bin", whole.concat()),
        ("good.bin.1", c.to_vec()),
        ("one.bin", [a, b].concat()),
        ("order.bin", whole.concat()),
        ("two.bin", [a, c].concat()),
    ];
    let kept: Vec<String> = names(&downlink).into_iter().filter(|name| name != ".partial").collect();
    assert_eq!(kept, expected.iter().map(|(name, _)| *name).collect::<Vec<_>>());
    for (name, content) in expected {
        assert_eq!(std::fs::read(downlink.join(name)).unwrap(), content, "{name}");
    }
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
    assert!(!server.store.join("outside.bin").exists() && !server.store.parent().unwrap().join("outside.bin").exists());
    assert!(server.gds.records(&["fprime.file.packet"]).await.is_empty());
    let progress = server.gds.records(&["fprime.file.downlink"]).await;
    assert!(!progress.is_empty() && progress.iter().all(|r| r.entity.is_some()));
    server.healthy();
}

/// FIL-8: a File Data PDU of no bytes writes nothing, so it changes neither the file nor its progress,
/// wherever it comes.
#[tokio::test]
async fn cfdp_file_data_of_no_bytes_changes_neither_the_file_nor_its_progress() {
    let server = Server::start("cfdp-no-bytes", &[("protocol", "cfdp"), ("timeout", "1.5")]).await;
    let (a, b) = (&[b'A'; 300][..], &[b'B'; 300][..]);
    let none = |transaction: u64, offset: u64| file_data(transaction, offset, &[]);
    let cases = [
        ("first", vec![metadata(1, 600, "first"), none(1, 0), file_data(1, 0, a), file_data(1, 300, b)]),
        ("ahead", vec![metadata(2, 600, "ahead"), none(2, 300), file_data(2, 0, a), file_data(2, 300, b)]),
        (
            "middle",
            vec![metadata(3, 600, "middle"), file_data(3, 0, a), none(3, 600), none(3, 600), file_data(3, 300, b)],
        ),
        ("last", vec![metadata(4, 600, "last"), file_data(4, 0, a), file_data(4, 300, b), none(4, 600)]),
        // Before the Metadata PDU, when the size of the file is not known.
        ("beyond", vec![none(5, 700), metadata(5, 600, "beyond"), file_data(5, 0, a), file_data(5, 300, b)]),
    ];
    for (transaction, (name, packets)) in (1..).zip(cases) {
        for packet in packets.iter().chain([&eof(transaction, &[a, b])]) {
            server.gds.receive(packet).await;
        }
        let ended = wait_for!(
            format!("the end of {name}"),
            server.downlinks().await.into_iter().find(|t| t["name"] == name && t["state"] != "transferring")
        );
        assert_eq!((&ended["state"], &ended["done"]), (&json!("finished"), &json!(600)), "{name}: {ended}");
        assert_eq!(std::fs::read(server.store.join("downlink").join(name)).unwrap(), [a, b].concat(), "{name}");
    }
    assert_eq!(server.reports().await, Vec::<String>::new());
    server.healthy();
}

/// FIL-8: a Metadata PDU that comes after its file is finished, the last of its transfer or a second one,
/// starts no transfer: the list has the files that were sent and no other.
#[tokio::test]
async fn cfdp_metadata_pdu_that_comes_after_the_end_starts_no_transfer() {
    let server = Server::start("cfdp-late-metadata", &[("protocol", "cfdp"), ("timeout", "0.5")]).await;
    let (a, c) = (&[b'A'; 300][..], &[b'C'; 77][..]);
    let packets = [
        file_data(1, 0, a),
        eof(1, &[a]),
        metadata(1, 300, "late.bin"),
        metadata(2, 77, "twice.bin"),
        file_data(2, 0, c),
        eof(2, &[c]),
        metadata(2, 77, "twice.bin"),
        // A file after them: once it is finished the PDUs before it have been handled.
        metadata(3, 77, "after.bin"),
        file_data(3, 0, c),
        eof(3, &[c]),
    ];
    for packet in &packets {
        server.gds.receive(packet).await;
    }
    server.downlink("after.bin", "finished").await;
    let shown: Vec<String> =
        server.downlinks().await.iter().map(|t| format!("{} {}", t["name"].as_str().unwrap(), t["state"])).collect();
    assert_eq!(shown, ["cfdp-42-1 \"finished\"", "twice.bin \"finished\"", "after.bin \"finished\""]);
    let reports = server.reports().await;
    assert_eq!(reports.iter().filter(|report| report.contains("a transfer that has ended")).count(), 2, "{reports:?}");
    assert_eq!(names(&server.store.join("downlink/.partial")), Vec::<String>::new());
    server.healthy();
}

/// FIL-11: a CFDP transfer in progress when the GDS stops ends as failed, as one of file packets does.
#[tokio::test]
async fn a_cfdp_downlink_in_progress_when_the_gds_stops_fails_and_leaves_no_partial_file() {
    let server = Server::start("cfdp-stopped", &[("protocol", "cfdp")]).await;
    for packet in [metadata(1, 677, "stopped.bin"), file_data(1, 0, &[b'A'; 300])] {
        server.gds.receive(&packet).await;
    }
    wait_for!("the data", server.downlinks().await.into_iter().find(|t| t["done"] == 300));
    server.gds.core.stop().await.unwrap();
    let downlink = server.store.join("downlink");
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
    assert_eq!(names(&downlink), vec![".partial"]);
    let ended = server.downlinks().await.remove(0);
    assert_eq!((&ended["state"], &ended["reason"]), (&json!("failed"), &json!("the GDS stopped")), "{ended}");
    assert!(ended["ended"].is_string(), "{ended}");
}

/// FIL-8: a Metadata PDU and an EOF PDU that give two sizes fail the transfer, whichever comes first.
#[tokio::test]
async fn cfdp_sizes_that_disagree_fail_the_transfer_in_either_order() {
    let server = Server::start("cfdp-sizes", &[("protocol", "cfdp")]).await;
    let a = &[b'A'; 10][..];
    for (transaction, name, eof_first) in [(1, "metadata-first.bin", false), (2, "eof-first.bin", true)] {
        let (first, last) = (metadata(transaction, 20, name), eof(transaction, &[a]));
        let pdus = match eof_first {
            false => [first, file_data(transaction, 0, a), last],
            true => [last, first, file_data(transaction, 0, a)],
        };
        for pdu in pdus {
            server.gds.receive(&pdu).await;
        }
        let ended = wait_for!("the end", {
            let ended = |t: &Value| t["destination"] == name && t["state"] != "transferring";
            server.downlinks().await.into_iter().find(ended)
        });
        let reason = json!("the EOF PDU says 10 bytes, the Metadata PDU 20");
        assert_eq!((&ended["state"], &ended["reason"]), (&json!("failed"), &reason), "{name}: {ended}");
    }
    assert_eq!(names(&server.store.join("downlink")), vec![".partial"]);
    assert_eq!(names(&server.store.join("downlink/.partial")), Vec::<String>::new());
    server.healthy();
}

/// No PDU makes the decoder panic. Every transfer here has one PDU cut at some length or with
/// one byte changed: nothing faults, and every file kept is the file that was sent.
#[tokio::test]
async fn cfdp_pdus_cut_or_changed_fault_nothing_and_give_no_wrong_file() {
    let server = Server::start("cfdp-malformed", &[("protocol", "cfdp"), ("timeout", "0.3")]).await;
    let content: Vec<u8> = (1..=10).collect();
    let transfer = |trial: u64| {
        [metadata(trial, 10, &format!("t{trial:04}.bin")), file_data(trial, 0, &content), eof(trial, &[&content])]
    };
    // (the PDU of the transfer that is changed, where, and how: `None` cuts it there)
    let mut changes: Vec<(usize, usize, Option<u8>)> = Vec::new();
    for (which, packet) in transfer(0).iter().enumerate() {
        for at in 2..packet.len() {
            changes.push((which, at, None));
            changes.extend([0x01, 0x80, 0xff].map(|mask| (which, at, Some(mask))));
        }
    }
    for (batch, changes) in changes.chunks(12).enumerate() {
        for (index, (which, at, mask)) in changes.iter().enumerate() {
            let mut packets = transfer((batch * 12 + index) as u64 + 1);
            match mask {
                Some(mask) => packets[*which][*at] ^= mask,
                None => packets[*which].truncate(*at),
            }
            for packet in &packets {
                server.gds.receive(packet).await;
            }
        }
        // A transfer that cannot end is given up after the time-out; at most 16 are in progress.
        wait_for!(
            "the transfers to end",
            server.downlinks().await.iter().all(|t| t["state"] != "transferring").then_some(())
        );
    }
    server.healthy();
    let downlink = server.store.join("downlink");
    let kept: Vec<String> = names(&downlink).into_iter().filter(|name| name != ".partial").collect();
    // A change of the name, or of a byte nothing reads, still gives the file.
    assert!(kept.len() > 100 && kept.len() < changes.len(), "{} files of {} transfers", kept.len(), changes.len());
    for name in &kept {
        assert_eq!(std::fs::read(downlink.join(name)).unwrap(), content, "{name}");
    }
    assert_eq!(names(&downlink.join(".partial")), Vec::<String>::new());
    let refused = server.gds.records(&["gds.decode_error"]).await;
    assert!(refused.len() > 100, "{} decode errors", refused.len());
    assert!(
        !refused.iter().any(|r| r.body.to_string().contains("panic")),
        "a panic was caught: the checks before the decoding missed it"
    );
}

/// The PDUs of an uplink, without the packet type: what each says, and its file data.
fn uplinked(server: &Server) -> Vec<(Header, Pdu, Vec<u8>)> {
    let decoded = |packet: &Vec<u8>| {
        let (header, pdu) = pdu::decode(packet).unwrap();
        let data = match pdu {
            Pdu::FileData { length, .. } => packet[packet.len() - length..].to_vec(),
            _ => Vec::new(),
        };
        (header, pdu, data)
    };
    server.sent().iter().map(decoded).collect()
}

/// An event of `CfdpManager` about the reception of `transaction` from entity 100.
async fn cfdp_event(server: &Server, name: &str, severity: &str, transaction: u64) {
    let args = json!({"seqNum": transaction, "transactionSeq": transaction, "srcEid": 100});
    let name = format!("FileHandlingCfdp.cfdpManager.{name}");
    let body = json!({"name": name, "severity": severity, "args": args, "display_text": "text"});
    let record = groundkit_core::NewRecord::new("fprime.event", body);
    server.gds.context("events").records.publish(record).await.unwrap();
}

/// FIL-1 over CFDP: the files captured with `Ref` go up as the PDUs `Ref` accepted, and the events of
/// `CfdpManager` say how an uplink ended.
#[tokio::test]
async fn cfdp_uplinks_send_metadata_file_data_and_eof_and_end_as_the_flight_side_says() {
    let server = Server::start("cfdp-uplink", &[("protocol", "cfdp"), ("cooldown", "0.001")]).await;
    let mut transactions = Vec::new();
    for name in ["empty", "few", "segment", "segment-plus-1"] {
        let (content, before) = (fixture(&format!("{name}.bin")), server.sent().len());
        let destination = format!("uplink-{name}.bin");
        assert_eq!(server.upload(&[("name", "ground.bin"), ("destination", &destination)], &content).await.0, 200);
        // Metadata, the file in segments of 981 bytes, EOF.
        let count = 2 + content.len().div_ceil(981);
        wait_for!(format!("the PDUs of {name}"), (server.sent().len() == before + count).then_some(()));
        let ours = uplinked(&server)[before..].to_vec();
        let header = ours[0].0;
        assert_eq!((header.source_entity, header.destination_entity, header.acknowledged), (100, 42, false));
        assert!(ours.iter().all(|(other, ..)| *other == header) && !transactions.contains(&header.transaction));
        transactions.push(header.transaction);
        let Pdu::Metadata { size, destination: named, modular_checksum: true, .. } = &ours[0].1 else {
            panic!("{name}: {:?}", ours[0].1)
        };
        assert_eq!((*size, named), (content.len() as u64, &destination));
        // What follows the Metadata PDU says what the PDUs `Ref` accepted say.
        let theirs: Vec<_> = captured(&format!("uplink/{name}.pdus"))
            .iter()
            .map(|packet| (pdu::decode(&packet[2..]).unwrap().1, packet.clone()))
            .collect();
        assert_eq!(theirs.len(), ours.len(), "{name}");
        for ((our, data), (their, packet)) in ours.iter().map(|(_, pdu, data)| (pdu, data)).zip(&theirs).skip(1) {
            assert_eq!(our, their, "{name}");
            assert_eq!(data[..], packet[packet.len() - data.len()..], "{name}");
        }
        // Every packet starts with the packet type; the PDU follows.
        let raw: Vec<u8> = server.gds.link.sent().iter().flat_map(|frame| frame.to_vec()).collect();
        assert_eq!(raw[2..6], [0, 3, 0x24, 0]);
    }
    // An event about another transaction says nothing of this one, and without one the file was sent.
    cfdp_event(&server, "RxFileTransferCompleted", "ACTIVITY_HI", transactions[3] + 100).await;
    wait_for!("segment-plus-1 to end", (server.uplink("ground.bin").await["state"] == "sent").then_some(()));

    // The flight software holds five receptions at a time: the sixth file would wait in the queue.
    let server = Server::start("cfdp-events", &[("protocol", "cfdp"), ("cooldown", "0.001")]).await;
    let upload = |destination: &'static str| {
        let server = &server;
        async move {
            let before = server.sent().len();
            assert_eq!(server.upload(&[("name", "e.bin"), ("destination", destination)], &[7; 2000]).await.0, 200);
            wait_for!("its PDUs", (server.sent().len() == before + 5).then_some(()));
            uplinked(server).last().unwrap().0.transaction
        }
    };
    let transaction = upload("/flight/done.bin").await;
    cfdp_event(&server, "RxFileTransferCompleted", "ACTIVITY_HI", transaction).await;
    wait_for!("the receipt", (server.uplink("e.bin").await["state"] == "finished").then_some(()));
    for name in ["RxFileTransferFailed", "RxTransactionLimitReached"] {
        let transaction = upload("/flight/failed.bin").await;
        cfdp_event(&server, name, "WARNING_LO", transaction).await;
        let failed = wait_for!(name, Some(server.uplink("e.bin").await).filter(|t| t["state"] == "failed"));
        assert!(failed["reason"].as_str().unwrap().contains(name), "{failed}");
    }

    // What class 1 cannot do is refused with the reason, and what it can do differently is done.
    let (status, message) =
        server.upload(&[("name", "p.bin"), ("destination", "p.bin"), ("packets", "1,2")], &[7; 600]).await;
    assert_eq!(status, 422, "{message}");
    assert!(message.as_str().unwrap().contains("packets cannot be selected with protocol cfdp"), "{message}");
    let (status, answer) = server.post("/uplink/cancel-packet").await;
    assert_eq!(status, 409);
    assert!(answer["error"]["message"].as_str().unwrap().contains("protocol cfdp"), "{answer}");
    // A canceled uplink ends with an EOF PDU that says so, for the flight side to drop what it has.
    let server =
        Server::start("cfdp-cancel", &[("protocol", "cfdp"), ("cooldown", "0.02"), ("chunk-size", "100")]).await;
    assert_eq!(server.upload(&[("name", "c.bin"), ("destination", "c.bin")], &vec![7; 50_000]).await.0, 200);
    wait_for!("c.bin to start", (server.uplink("c.bin").await["done"].as_u64() > Some(0)).then_some(()));
    let id = server.uplink("c.bin").await["id"].as_str().unwrap().to_string();
    assert_eq!(server.post(&format!("/uplink/{id}/cancel")).await.0, 200);
    wait_for!("c.bin to be canceled", (server.uplink("c.bin").await["state"] == "canceled").then_some(()));
    let (_, last, _) =
        wait_for!("the EOF PDU", uplinked(&server).pop().filter(|(_, pdu, _)| matches!(pdu, Pdu::Eof { .. })));
    let Pdu::Eof { condition, size, .. } = last else { unreachable!() };
    assert!(condition == pdu::CANCELED && size > 0 && size < 50_000, "{last:?}");
    server.healthy();
}

/// A dictionary with one command of each of the named component instances.
fn dictionary_of(instances: &[&str]) -> Dictionary {
    let commands: Vec<Value> = instances
        .iter()
        .enumerate()
        .map(|(i, instance)| json!({"name": format!("{instance}.SendFile"), "commandKind": "async", "opcode": i, "formalParams": []}))
        .collect();
    let text = json!({"typeDefinitions": [], "commands": commands, "events": [], "telemetryChannels": []});
    Dictionary::parse("test", &text.to_string()).unwrap()
}

/// The warnings of the status once the plugin runs with this dictionary and these options.
async fn warnings(test: &str, options: &[(&str, &str)], instances: &[&str]) -> Vec<String> {
    let server = Server::start_with(test, options, dictionary_of(instances)).await;
    // The queue has sent a file: it runs, and a warning is given before it does.
    assert_eq!(server.upload(&[("name", "a.bin"), ("destination", "a.bin")], b"a").await.0, 200);
    for _ in 0..5000 {
        if server.uplink("a.bin").await["state"] != "queued" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_ne!(server.uplink("a.bin").await["state"], "queued");
    let status = server.gds.core.status.snapshot();
    status["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_dictionary_of_the_other_file_protocol_is_a_warning_and_the_protocol_stays_as_configured() {
    let cfdp = ["FileHandlingCfdp.cfdpManager", "cmdDisp"];
    let fprime = ["FileHandling.fileDownlink", "cmdDisp"];
    let with_cfdp = warnings("hint-default", &[], &cfdp).await;
    assert_eq!(with_cfdp.len(), 1, "{with_cfdp:?}");
    assert!(with_cfdp[0].contains("cfdpManager") && with_cfdp[0].contains("--files-protocol cfdp"), "{with_cfdp:?}");
    let with_fprime = warnings("hint-cfdp", &[("protocol", "cfdp")], &fprime).await;
    assert_eq!(with_fprime.len(), 1, "{with_fprime:?}");
    assert!(with_fprime[0].contains("--files-protocol fprime"), "{with_fprime:?}");

    // The protocol that matches, a dictionary with both components or with neither: no warning.
    assert!(warnings("hint-none-1", &[("protocol", "cfdp")], &cfdp).await.is_empty());
    assert!(warnings("hint-none-2", &[], &fprime).await.is_empty());
    let both = ["FileHandlingCfdp.cfdpManager", "FileHandling.fileDownlink"];
    assert!(warnings("hint-none-3", &[], &both).await.is_empty());
    assert!(warnings("hint-none-4", &[("protocol", "cfdp")], &both).await.is_empty());
    assert!(warnings("hint-none-5", &[], &["cmdDisp"]).await.is_empty());
    assert!(warnings("hint-none-6", &[("protocol", "cfdp")], &["cmdDisp"]).await.is_empty());
}

/// The parameters of an upload are those of `POST /files/uplink` alone.
#[tokio::test]
async fn a_parameter_a_route_does_not_take_is_refused_before_it_acts() {
    let server = Server::start("unknown-parameter", &[]).await;
    let none = json!("unknown parameter \"name\"; this route takes no parameter");
    for path in
        ["/uplink/pause?name=a", "/uplink/resume?name=a", "/uplink/cancel-packet?name=a", "/uplink/1/cancel?name=a"]
    {
        let (status, answer) = server.post(path).await;
        assert_eq!((status, &answer["error"]["message"]), (400, &none), "{path}");
    }
    for path in ["/uplink?name=a", "/downlink?name=a", "/downlink/a.bin?name=a"] {
        let (status, answer) = server.get(path).await;
        assert_eq!((status, &answer["error"]["message"]), (400, &none), "{path}");
    }
    let (_, queue) = server.get("/uplink").await;
    assert_eq!(queue["paused"], false);
    let (status, message) =
        server.upload(&[("name", "a.bin"), ("destination", "/a.bin"), ("chunks", "8")], b"abc").await;
    let takes = "chunk, cooldown, destination, directory, name, packets, store";
    assert_eq!((status, message), (400, json!(format!("unknown parameter \"chunks\"; this route takes: {takes}"))));
    let (_, queue) = server.get("/uplink").await;
    assert_eq!(queue["files"], json!([]));
}
