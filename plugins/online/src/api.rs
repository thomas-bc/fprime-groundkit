//! The public API of a running GDS, as this command line uses it.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use groundkit_client::{seq, Client, Stream, StreamMessage};
use groundkit_core::serde_json::Value;
use groundkit_core::{Error, Result};

const PAGE: &str = "1000";

/// A base64 packet of the API in hexadecimal.
pub fn hex(packet: &str) -> Result<String> {
    let bytes = STANDARD.decode(packet).map_err(|_| Error::Invalid("the packet is not base64".into()))?;
    Ok(groundkit_core::hex(&bytes))
}

/// Stored records of `kind` after `*after` that `accepts` keeps, up to `until` when given, in the
/// order of their flight times within a `Window`; `*after` moves along. The gaps of storage among
/// them (STO-9) are read too and said on the error output, as `follow` does.
pub async fn history(
    api: &Client,
    kind: &str,
    after: &mut u64,
    until: Option<u64>,
    accepts: &impl Fn(&Value) -> bool,
    on_record: &mut impl FnMut(&Value),
) -> Result<()> {
    let mut window = Window::default();
    'pages: loop {
        let from = after.to_string();
        let kinds = format!("{kind},{}", groundkit_core::KIND_STORAGE_GAP);
        let mut page = api.get("/records", &[("kind", &kinds), ("after_seq", &from), ("limit", PAGE)]).await?;
        for record in page["records"].as_array_mut().into_iter().flatten() {
            let Some(at) = seq(&record["seq"]) else { continue };
            if until.is_some_and(|until| at > until) {
                break 'pages;
            }
            *after = at;
            if let Some(lost) = gap(record) {
                groundkit_core::err!("{lost}");
            } else if accepts(record) {
                if let Some(earliest) = window.push(record.take()) {
                    on_record(&earliest);
                }
            }
        }
        match seq(&page["next"]) {
            Some(next) => *after = (*after).max(next),
            None => break,
        }
    }
    while let Some(record) = window.pop() {
        on_record(&record);
    }
    Ok(())
}

/// Records of `kind` after `*after` that `accepts` keeps, stored ones first and then live ones, each
/// once (API-6). The stored ones, and the live ones that arrive within `HOLD` of each other, are
/// given to `on_record` in the order of their flight times within a `Window`. Returns after the
/// first record `on_record` takes when `first_only`; otherwise only on an error.
/// Reconnects where it stopped when the GDS drops this client for being slow.
/// `opened` is a stream of `kind` that was opened earlier, before the record that follows `*after` was
/// made, to read first: it has the records that storage did not keep since, which no stream opened now gives.
/// A stream of one kind also carries the gaps of storage (STO-9): each is said on the error output
/// and never given as a record of `kind`.
pub async fn follow(
    api: &Client,
    kind: &str,
    mut opened: Option<Stream>,
    after: &mut u64,
    first_only: bool,
    accepts: &impl Fn(&Value) -> bool,
    on_record: &mut impl FnMut(&Value) -> bool,
) -> Result<()> {
    loop {
        let mut stream = match opened.take() {
            Some(stream) => stream,
            None => api.stream(kind, Some(*after)).await?,
        };
        let mut window = Window::default();
        // Stored records are held until the stream says it is live; live ones for `HOLD`.
        let (mut live, mut due) = (false, None);
        loop {
            let next = async {
                match due {
                    Some(due) if live => tokio::time::timeout_at(due, stream.next()).await.ok(),
                    _ => Some(stream.next().await),
                }
            };
            let (mut flush, mut lagged) = (false, false);
            let mut earliest = None;
            match next.await.transpose()? {
                None => flush = true,
                Some(StreamMessage::Record(record)) => {
                    // A record seen before a reconnection is not printed twice.
                    if let Some(at) = seq(&record["seq"]).filter(|at| at > after) {
                        *after = at;
                        if let Some(lost) = gap(&record) {
                            groundkit_core::err!("{lost}");
                        } else if accepts(&record) {
                            due = due.or(Some(tokio::time::Instant::now() + HOLD));
                            earliest = window.push(record);
                        }
                    }
                }
                Some(StreamMessage::Live(_)) => (live, flush) = (true, true),
                Some(StreamMessage::Lagged(last)) => {
                    *after = last.map_or(*after, |last| last.max(*after));
                    (flush, lagged) = (true, true);
                }
            }
            while let Some(record) = earliest.take().or_else(|| flush.then(|| window.pop()).flatten()) {
                if on_record(&record) && first_only {
                    return Ok(());
                }
            }
            if flush {
                due = None;
            }
            if lagged {
                break;
            }
        }
    }
}

/// What is said of a `gds.storage_gap` record; nothing of a record of another kind.
fn gap(record: &Value) -> Option<String> {
    let lost = |name: &str| seq(&record["body"][name]);
    (record["kind"] == groundkit_core::KIND_STORAGE_GAP).then(|| match (lost("first_seq"), lost("last_seq")) {
        (Some(first), Some(last)) => {
            format!("warning: storage failed: the records {first} to {last} were not stored, what follows may miss some of them")
        }
        _ => "warning: storage failed: records were not stored, what follows may miss some of them".to_string(),
    })
}

/// How long `follow` holds a live record for others to put in order with it.
const HOLD: std::time::Duration = std::time::Duration::from_millis(100);

/// The records a `Window` holds at most, whatever their size: what is read never takes more memory
/// than these. The number is a choice of its own; that it equals `PAGE` means nothing.
const WINDOW: usize = 1000;

/// A record held, by flight time and then by arrival; the earliest is the greatest, for the heap.
struct Held((u64, u64, u64), Value);

impl Ord for Held {
    fn cmp(&self, other: &Held) -> std::cmp::Ordering {
        other.0.cmp(&self.0)
    }
}

impl PartialOrd for Held {
    fn partial_cmp(&self, other: &Held) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Held) -> bool {
        self.0 == other.0
    }
}

impl Eq for Held {}

/// Puts records in the order printed: by flight time, and by arrival where the times are equal
/// (stored records and the API keep the order of arrival). It holds `WINDOW` records: one is out
/// of this order only when more than `WINDOW` records of later flight times arrived before it.
#[derive(Default)]
struct Window {
    held: std::collections::BinaryHeap<Held>,
    arrived: u64,
}

impl Window {
    /// Holds `record`; the earliest record held when that makes more than `WINDOW`.
    fn push(&mut self, record: Value) -> Option<Value> {
        let field = |name: &str| record["flight_time"][name].as_u64().unwrap_or(0);
        let key = (field("seconds"), field("microseconds"), self.arrived);
        self.arrived += 1;
        self.held.push(Held(key, record));
        if self.held.len() > WINDOW {
            return self.pop();
        }
        None
    }

    /// The earliest record held.
    fn pop(&mut self) -> Option<Value> {
        self.held.pop().map(|held| held.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::axum::extract::ws::{Message as Sent, WebSocketUpgrade};
    use groundkit_core::axum::extract::Query;
    use groundkit_core::axum::routing::get;
    use groundkit_core::axum::{Json, Router};
    use groundkit_core::serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn a_base64_packet_is_shown_in_hexadecimal() {
        for (text, shown) in [("", ""), ("AQI=", "0102"), ("Zg==", "66"), ("Zm9vYmFy", "666f6f626172")] {
            assert_eq!(hex(text).unwrap(), shown);
        }
        assert!(hex("not base64!").is_err());
    }

    #[test]
    fn base64_packets_print_as_hexadecimal() {
        assert_eq!(hex("AAABAAAA").unwrap(), "000001000000");
        assert_eq!(hex("3q2+7w==").unwrap(), "deadbeef");
        assert_eq!(hex("3q2+").unwrap(), "deadbe");
        assert!(hex("*").is_err());
    }

    fn record(seq: u64, seconds: u64, microseconds: u64) -> Value {
        json!({"seq": seq, "flight_time": {"seconds": seconds, "microseconds": microseconds}})
    }

    #[test]
    fn records_are_ordered_by_flight_time_then_arrival() {
        // The pair of the verifier's capture: the later event arrived first.
        let mut window = Window::default();
        for held in
            [record(1, 1795286019, 21047), record(2, 1795286019, 21040), record(3, 1795286019, 21047), record(4, 5, 0)]
        {
            assert_eq!(window.push(held), None);
        }
        let order: Vec<u64> = std::iter::from_fn(|| window.pop()).map(|r| r["seq"].as_u64().unwrap()).collect();
        assert_eq!(order, [4, 2, 1, 3]);
    }

    /// A stand-in for the GDS that holds `records`, with the pages of `/records` it has served.
    async fn stored(records: Vec<Value>) -> (Client, Arc<AtomicUsize>) {
        let pages = Arc::new(AtomicUsize::new(0));
        let served = pages.clone();
        let page = move |Query(query): Query<HashMap<String, String>>| async move {
            served.fetch_add(1, Ordering::SeqCst);
            let after: u64 = query["after_seq"].parse().unwrap();
            let limit: usize = query["limit"].parse().unwrap();
            let rest: Vec<&Value> = records.iter().filter(|r| seq(&r["seq"]).unwrap() > after).collect();
            let next = (rest.len() > limit).then(|| rest[limit - 1]["seq"].clone());
            Json(json!({"records": rest.into_iter().take(limit).collect::<Vec<_>>(), "next": next}))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let router = Router::new().route("/api/v1/records", get(page));
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });
        (Client::new(base, "test".into()), pages)
    }

    /// The sequence numbers `history` gives of what `accepts` keeps, and the pages served when the first was given.
    async fn read(records: Vec<Value>, accepts: impl Fn(&Value) -> bool) -> (Vec<u64>, usize) {
        let (api, pages) = stored(records).await;
        let (mut given, mut pages_at_first) = (Vec::new(), 0);
        let mut on_record = |record: &Value| {
            if given.is_empty() {
                pages_at_first = pages.load(Ordering::SeqCst);
            }
            given.push(seq(&record["seq"]).unwrap());
        };
        history(&api, "fprime.event", &mut 0, None, &accepts, &mut on_record).await.unwrap();
        (given, pages_at_first)
    }

    #[tokio::test]
    async fn history_is_given_while_it_is_read_in_flight_time_order_within_the_window() {
        // 5 pages in the order of arrival; the flight time of record n is n seconds, but for:
        let mut records: Vec<Value> = (1..=5000).map(|n| record(n, n, 0)).collect();
        records[1999] = record(2000, 1001, 500); // 999 records late: within the window
        records[2500] = record(2501, 2500, 0); // the time of the one before: by arrival
        records[4499] = record(4500, 3000, 500); // 1499 records late: beyond the window
        let (given, pages_at_first) = read(records, |_| true).await;

        // The first record is given once the window is full, not after the last page.
        assert_eq!(pages_at_first, 2);
        let mut expected: Vec<u64> = (1..=5000).filter(|n| ![2000, 4500].contains(n)).collect();
        expected.insert(1001, 2000);
        // What the window gives up: 4500 follows the last record given when it arrived, 3499.
        expected.insert(3499, 4500);
        assert_eq!(given, expected);
    }

    #[tokio::test]
    async fn the_window_counts_only_the_records_the_filter_keeps() {
        // The record of 3001 is 2000 records late, and 500 of those the filter keeps.
        let mut records: Vec<Value> = (1..=5000).map(|n| record(n, n, 0)).collect();
        records[3000] = record(3001, 1001, 500);
        let kept = |record: &Value| seq(&record["seq"]).unwrap() % 4 == 1;
        let (given, _) = read(records, kept).await;
        let mut expected: Vec<u64> = (1..=5000).filter(|n| n % 4 == 1 && *n != 3001).collect();
        expected.insert(251, 3001);
        assert_eq!(given, expected);
    }

    #[tokio::test]
    async fn followed_history_is_given_before_the_stream_is_live() {
        // 2500 stored records, the first two in the reverse order of their flight times, then a live one.
        let live = Arc::new(tokio::sync::Notify::new());
        let go = live.clone();
        let stream = move |upgrade: WebSocketUpgrade| async move {
            upgrade.on_upgrade(|mut socket| async move {
                let text = |message: Value| Sent::Text(message.to_string().into());
                for n in 1..=2500 {
                    let time = [2, 1].get(n as usize - 1).copied().unwrap_or(n);
                    socket.send(text(json!({"type": "record", "record": record(n, time, 0)}))).await.unwrap();
                }
                go.notified().await;
                socket.send(text(json!({"type": "live", "seq": "2500"}))).await.unwrap();
                socket.send(text(json!({"type": "record", "record": record(2501, 2501, 0)}))).await.unwrap();
                std::future::pending::<()>().await;
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Client::new(format!("http://{}/api/v1", listener.local_addr().unwrap()), "test".into());
        let router = Router::new().route("/api/v1/stream", get(stream));
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });

        let (given, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let following = tokio::spawn(async move {
            let mut on_record = |record: &Value| given.send(seq(&record["seq"]).unwrap()).is_ok();
            follow(&api, "fprime.event", None, &mut 0, false, &|_| true, &mut on_record).await
        });
        // All but the window is given while the stream is not live yet.
        let mut order = Vec::new();
        for _ in 0..1500 {
            order.push(seen.recv().await.unwrap());
        }
        live.notify_one();
        for _ in 0..1001 {
            order.push(seen.recv().await.unwrap());
        }
        following.abort();
        let expected: Vec<u64> = [2, 1].into_iter().chain(3..=2501).collect();
        assert_eq!(order, expected);
    }

    /// A stream of one kind carries the gaps of storage too (STO-9): a gap is no record of that kind.
    #[tokio::test]
    async fn a_storage_gap_in_the_stream_is_not_given_as_a_record_of_the_kind() {
        // The gap as `Record::to_json` gives it: no flight time, no identifier.
        let lost = json!({"seq": "5", "run": 1, "kind": "gds.storage_gap", "flight_time": null, "id": null,
            "body": {"first_seq": "2", "last_seq": "4"}});
        let event = |seq: u64| json!({"seq": seq.to_string(), "kind": "fprime.event", "flight_time": {"seconds": seq}});
        let records = [event(1), lost.clone(), event(6)];
        let stream = move |upgrade: WebSocketUpgrade| async move {
            upgrade.on_upgrade(|mut socket| async move {
                let text = |message: Value| Sent::Text(message.to_string().into());
                for record in records {
                    socket.send(text(json!({"type": "record", "record": record}))).await.unwrap();
                }
                socket.send(text(json!({"type": "live", "seq": "6"}))).await.unwrap();
                std::future::pending::<()>().await;
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Client::new(format!("http://{}/api/v1", listener.local_addr().unwrap()), "test".into());
        let router = Router::new().route("/api/v1/stream", get(stream));
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });

        let (mut given, mut after) = (Vec::new(), 0);
        let mut on_record = |record: &Value| {
            given.push(seq(&record["seq"]).unwrap());
            given.len() == 2
        };
        follow(&api, "fprime.event", None, &mut after, true, &|_| true, &mut on_record).await.unwrap();
        assert_eq!((given, after), (vec![1, 6], 6));
        // What the error output says of it, and of nothing else.
        assert_eq!(
            gap(&lost).as_deref(),
            Some("warning: storage failed: the records 2 to 4 were not stored, what follows may miss some of them")
        );
        assert_eq!(gap(&event(1)), None);
    }

    #[tokio::test]
    async fn following_for_one_record_ends_at_the_first_taken_in_flight_time_order() {
        // Stored in the reverse order of their flight times; the filter keeps the even ones.
        let stream = |upgrade: WebSocketUpgrade| async {
            upgrade.on_upgrade(|mut socket| async move {
                let text = |message: Value| Sent::Text(message.to_string().into());
                for n in 1..=6 {
                    socket.send(text(json!({"type": "record", "record": record(n, 10 - n, 0)}))).await.unwrap();
                }
                socket.send(text(json!({"type": "live", "seq": "6"}))).await.unwrap();
                std::future::pending::<()>().await;
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Client::new(format!("http://{}/api/v1", listener.local_addr().unwrap()), "test".into());
        let router = Router::new().route("/api/v1/stream", get(stream));
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });

        // What `command-send --wait` does: records refused while it counts, then one taken.
        let (mut ahead, mut seen, mut after) = (1, Vec::new(), 0);
        let even = |record: &Value| seq(&record["seq"]).unwrap().is_multiple_of(2);
        let mut on_record = |record: &Value| {
            seen.push(seq(&record["seq"]).unwrap());
            if ahead > 0 {
                ahead -= 1;
                return false;
            }
            true
        };
        follow(&api, "fprime.event", None, &mut after, true, &even, &mut on_record).await.unwrap();
        assert_eq!((seen, after), (vec![6, 4], 6));
    }
}
