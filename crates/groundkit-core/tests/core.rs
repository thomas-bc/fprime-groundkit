//! Core behaviour through the test doubles: pipeline order, replay then live, routing,
//! uplink outcomes, link control and fault containment.

use groundkit_core::options::{exposure_warning, seconds};
use groundkit_core::testing::{empty_dictionary, FakeGds, LengthFraming, Writes};
use groundkit_core::*;
use serde_json::json;
use std::sync::Arc;

/// Decodes packets of one type into `t.packet` records. Type 9 fails, type 8 panics.
struct TestDecoder(PacketMatch);

impl Decoder for TestDecoder {
    fn matches(&self) -> PacketMatch {
        self.0.clone()
    }
    fn decode(&self, packet: &[u8], _: &PacketMeta, _: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        match packet[1] {
            9 => Err(DecodeError("bad packet".into())),
            8 => panic!("decoder bug"),
            _ => Ok(vec![NewRecord {
                raw: bytes::Bytes::copy_from_slice(packet),
                ..NewRecord::new("t.packet", json!({"len": packet.len()}))
            }]),
        }
    }
}

struct TestEncoder;

impl Encoder for TestEncoder {
    fn request_kind(&self) -> &'static str {
        "test"
    }
    fn record_kind(&self) -> &'static str {
        "t.sent"
    }
    fn encode(&self, request: &serde_json::Value, _: &Dictionary) -> Result<Encoded, ValidationError> {
        match request["byte"].as_u64() {
            Some(b) => Ok(Encoded {
                packet: vec![b as u8].into(),
                id: Some(7),
                body: json!({"byte": b}),
                meta: Default::default(),
            }),
            None => Err(ValidationError("byte is missing".into())),
        }
    }
}

/// Panics on the first record it receives.
struct PanicHandler;

#[async_trait]
impl Handler for PanicHandler {
    fn subscription(&self) -> Filter {
        Filter::kinds(&["t.packet"])
    }
    async fn run(self: Box<Self>, _: Context, mut records: RecordStream) -> Result<()> {
        records.next().await;
        panic!("handler bug");
    }
}

fn typed(packet_type: u32) -> PacketMatch {
    PacketMatch { packet_type: Some(PacketType(packet_type)), meta: vec![] }
}

struct TestPlugin;

impl Plugin for TestPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "test", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec::new("t.packet", ""))?;
        reg.add_kind(KindSpec { has_entities: true, ..KindSpec::new("t.sent", "") })?;
        reg.add_kind(KindSpec { transient: true, ..KindSpec::new("t.transient", "") })?;
        for packet_type in [1, 8, 9] {
            reg.add_decoder(Arc::new(move |_| Ok(Box::new(TestDecoder(typed(packet_type))))))?;
        }
        reg.add_encoder("test", Arc::new(|_| Ok(Box::new(TestEncoder))))
    }
}

struct FaultyPlugin;

impl Plugin for FaultyPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "faulty", version: "1", requires_kinds: vec!["t.packet"], ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_handler(Arc::new(|_| Ok(Box::new(PanicHandler))))?;
        Ok(())
    }
}

async fn gds() -> FakeGds {
    FakeGds::start(&[&TestPlugin], empty_dictionary()).await.unwrap()
}

#[tokio::test]
async fn records_are_numbered_stored_then_broadcast() {
    let gds = gds().await;
    let records = &gds.core.records;
    let mut live = records.subscribe(Filter::default(), None);
    for n in 0..5 {
        let seq = records.publish(NewRecord::new("t.packet", json!({"n": n}))).await.unwrap();
        // Record 1 is the `gds.status` record of the link connecting.
        assert_eq!(seq, n + 2);
    }
    for n in 2..=6 {
        let record = live.next().await.unwrap();
        assert_eq!((record.seq, record.run, record.stored), (n, 1, true));
        // Broadcast follows storage: a live record is already in the store.
        assert!(records.cursor() >= n);
        let stored = records.query(Query { after_seq: Some(n - 1), limit: 1, ..Default::default() }).await.unwrap();
        assert_eq!(stored.records[0], record);
    }
    assert!(records.publish(NewRecord::new("t.unregistered", json!({}))).await.is_err());
}

#[tokio::test]
async fn transient_records_are_live_only() {
    let gds = gds().await;
    let mut live = gds.core.records.subscribe(Filter::kinds(&["t.transient"]), None);
    gds.core.records.publish(NewRecord::new("t.transient", json!({}))).await.unwrap();
    // `stored` is false only for a record that storage lost, not for a transient one.
    assert!(live.next().await.unwrap().stored);
    assert!(gds.records(&["t.transient"]).await.is_empty());
}

#[tokio::test]
async fn a_handler_that_falls_behind_transient_records_is_reported() {
    let gds = gds().await;
    let records = gds.core.records.clone();
    let mut live = records.subscribe(Filter::kinds(&["t.transient"]), None);
    // More than the queue of a subscription holds (10,000, rounded up to a power of two), before the handler reads one.
    for n in 0..20_000 {
        records.publish(NewRecord::new("t.transient", json!({"n": n}))).await.unwrap();
    }
    assert_eq!(gds.core.status.snapshot()["counters"]["subscriber_lagged"], json!(null));
    records.publish(NewRecord::new("t.transient", json!({"n": "last"}))).await.unwrap();
    records.flush().await;
    // They are not in storage to be read again: the handler continues with what comes next, and the status says so.
    let next = tokio::spawn(async move { live.next().await.unwrap() });
    let status = &gds.core.status;
    let lagged = || status.snapshot()["counters"]["subscriber_lagged"].clone();
    let counted = async {
        while lagged() == json!(null) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), counted).await.expect("the lag is not counted");
    assert_eq!(lagged(), json!(1));
    let warnings = status.snapshot()["warnings"].to_string();
    assert!(warnings.contains("t.transient") && warnings.contains("fell behind"), "{warnings}");
    records.publish(NewRecord::new("t.transient", json!({"n": "after"}))).await.unwrap();
    assert_eq!(next.await.unwrap().body["n"], "after");
}

#[tokio::test]
async fn subscription_replays_then_continues_live_without_gap_or_repeat() {
    let gds = gds().await;
    let records = gds.core.records.clone();
    for n in 0..50 {
        records.publish(NewRecord::new("t.packet", json!({"n": n}))).await.unwrap();
    }
    // Publish while the subscriber is replaying.
    let publisher = tokio::spawn({
        let records = records.clone();
        async move {
            for n in 50..2500 {
                let kind = if n % 2 == 0 { "t.packet" } else { "t.sent" };
                records.publish(NewRecord::new(kind, json!({"n": n}))).await.unwrap();
            }
        }
    });
    let mut stream = records.subscribe(Filter::kinds(&["t.packet"]), Some(10));
    let mut seen = Vec::new();
    while seen.last() != Some(&2500) {
        let record = stream.next_strict().await.unwrap();
        assert_eq!(record.kind, "t.packet");
        seen.push(record.seq);
    }
    publisher.await.unwrap();
    let expected: Vec<u64> = (11..=51).chain((52..=2500).step_by(2)).collect();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn slow_subscriber_is_told_its_last_seq_or_resumes_from_storage() {
    let gds = gds().await;
    let records = gds.core.records.clone();
    let mut strict = records.subscribe(Filter::default(), None);
    let mut resuming = records.subscribe(Filter::default(), None);
    records.publish(NewRecord::new("t.packet", json!({}))).await.unwrap();
    assert_eq!(strict.next_strict().await.unwrap().seq, 2);
    assert_eq!(resuming.next().await.unwrap().seq, 2);
    // More than a subscriber queue holds, with nobody reading.
    for _ in 0..20_000 {
        records.publish(NewRecord::new("t.packet", json!({}))).await.unwrap();
    }
    records.flush().await;
    assert_eq!(strict.next_strict().await, Err(StreamEnd::Lagged { last_seq: 2 }));
    for seq in 3..=20_002 {
        assert_eq!(resuming.next().await.unwrap().seq, seq);
    }
}

#[tokio::test]
async fn a_handler_that_falls_behind_is_not_given_records_from_before_it_subscribed() {
    let gds = gds().await;
    let records = gds.core.records.clone();
    for n in 0..3 {
        records.publish(NewRecord::new("t.packet", json!({"old": n}))).await.unwrap();
    }
    records.flush().await;
    let mut handler = records.subscribe(Filter::kinds(&["t.packet"]), None);
    // More than a subscriber queue holds, before the handler was given a record of its kind.
    for _ in 0..20_000 {
        records.publish(NewRecord::new("t.sent", json!({}))).await.unwrap();
    }
    let new = records.publish(NewRecord::new("t.packet", json!({"new": true}))).await.unwrap();
    records.flush().await;
    let next = handler.next().await.unwrap();
    assert_eq!((next.seq, &next.body), (new, &json!({"new": true})));
    assert_eq!(gds.core.status.snapshot()["counters"]["subscriber_lagged"], json!(1));
}

#[tokio::test]
async fn packets_are_routed_and_bad_ones_recorded_without_stopping_the_link() {
    let gds = gds().await;
    gds.receive(&[0, 1, 0xAA]).await; // decoded
    gds.receive(&[0, 9]).await; // decoder error
    gds.receive(&[0, 8]).await; // decoder panic
    gds.receive(&[0, 5]).await; // no decoder
    gds.link.push(&[0, 0]); // framing error: input dropped, layer rebuilt
    gds.receive(&[0, 1]).await; // still decoded afterwards

    let mut all = gds.records(&[]).await;
    all.retain(|r| r.kind != KIND_STATUS);
    let kinds: Vec<&str> = all.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["t.packet", "gds.decode_error", "gds.decode_error", "gds.unknown_packet", "raw.discarded", "t.packet"]
    );
    assert_eq!(all[0].raw.as_ref(), [0, 1, 0xAA]);
    assert_eq!(all[1].body["reason"], "bad packet");
    assert_eq!(all[2].body["reason"], "decoder panicked: decoder bug");
    assert_eq!(all[3].body["packet_type"], 5);
    assert_eq!(all[4].body["reason"], "framing layer failed: zero-length frame");
    assert_eq!(gds.core.status.snapshot()["counters"]["packets_received"], 5);
}

#[tokio::test]
async fn a_frame_split_across_reads_is_reassembled() {
    let gds = gds().await;
    let frame = LengthFraming::frame(&[0, 1, 2, 3]);
    gds.link.push(&frame[..3]);
    gds.link.push(&frame[3..]);
    for _ in 0..1000 {
        if !gds.records(&["t.packet"]).await.is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    panic!("packet not received");
}

#[tokio::test]
async fn uplink_validates_sends_and_records_every_outcome() {
    let gds = gds().await;
    let uplink = &gds.core.uplink;

    // Dry run: encoded, not sent, not recorded.
    assert_eq!(uplink.dry_run("test", &json!({"byte": 5})).unwrap().packet.as_ref(), [5]);
    assert!(gds.link.sent().is_empty());

    let sent = uplink.send("test", &json!({"byte": 5}), "tester").await.unwrap();
    assert_eq!(gds.link.sent(), [LengthFraming::frame(&[5])]);

    let invalid = uplink.send("test", &json!({}), "tester").await;
    assert_eq!(invalid, Err(SendError::Invalid("byte is missing".into())));
    assert_eq!(uplink.send("nope", &json!({}), "tester").await, Err(SendError::UnknownKind("nope".into())));

    // Link disabled: rejected, never queued (LNK-11, LNK-22).
    gds.core.link.set_enabled(false);
    gds.wait_for_link(groundkit_core::LinkState::Disabled).await;
    assert_eq!(uplink.send("test", &json!({"byte": 6}), "tester").await, Err(SendError::LinkDown));
    gds.core.link.set_enabled(true);
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    uplink.send("test", &json!({"byte": 7}), "tester").await.unwrap();
    assert_eq!(gds.link.sent().len(), 2, "the rejected command was not sent later");

    let records = gds.records(&["t.sent"]).await;
    let outcomes: Vec<_> = records.iter().map(|r| r.body["outcome"].as_str().unwrap()).collect();
    assert_eq!(outcomes, ["sent", "rejected", "rejected", "sent"]);
    assert_eq!(records[0].seq, sent.seq);
    assert_eq!(records[0].entity.as_deref(), Some(sent.entity.as_str()));
    assert_eq!((records[0].id, records[0].body["client"].as_str()), (Some(7), Some("tester")));
    assert_eq!(records[0].body["link_bytes"], "AAEF"); // base64 of 00 01 05
    assert_eq!(records[2].body["reason"], "link down");
}

/// A request that goes away during the write (a client that closes its connection) leaves the write and
/// its record to their end.
#[tokio::test]
async fn a_request_whose_caller_goes_away_during_the_write_is_recorded_and_drops_the_connection() {
    let gds = gds().await;
    gds.core.link.set_write_timeout(std::time::Duration::from_millis(50));
    gds.link.set_writes(Writes::Stall);
    {
        let request = json!({"byte": 5});
        let send = std::pin::pin!(gds.core.uplink.send("test", &request, "tester"));
        // Polled once, the send is in the write that does not finish; then its caller drops it.
        tokio::select! {
            biased;
            sent = send => panic!("the send ended: {sent:?}"),
            _ = std::future::ready(()) => {}
        }
    }
    for _ in 0..5000 {
        if !gds.records(&["t.sent"]).await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    let records = gds.records(&["t.sent"]).await;
    let bodies: Vec<_> = records.iter().map(|r| &r.body).collect();
    let failed = json!({"byte": 5, "client": "tester", "outcome": "failed", "reason": "write timed out"});
    assert_eq!(bodies, [&failed]);
    let dropped = gds.records(&[KIND_STATUS]).await.iter().any(|r| r.body["error"] == "write timed out");
    assert!(dropped, "the connection of the write that failed is kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_records_of_requests_sent_at_once_are_in_the_order_of_the_link() {
    let gds = Arc::new(gds().await);
    let senders = (0..8u8).map(|sender| {
        let gds = gds.clone();
        tokio::spawn(async move {
            for _ in 0..2000 {
                gds.core.uplink.send("test", &json!({"byte": sender}), "tester").await.unwrap();
            }
        })
    });
    for sender in senders.collect::<Vec<_>>() {
        sender.await.unwrap();
    }
    let on_the_link = gds.link.sent();
    gds.core.records.flush().await;
    let mut recorded = Vec::new();
    let mut query = Query { kinds: vec!["t.sent".into()], limit: 1000, ..Default::default() };
    loop {
        let page = gds.core.records.query(query.clone()).await.unwrap();
        recorded.extend(page.records.iter().map(|r| LengthFraming::frame(&r.raw)));
        match page.next {
            Some(next) => query.after_seq = Some(next),
            None => break,
        }
    }
    assert_eq!(recorded.len(), on_the_link.len());
    let moved = recorded.iter().zip(&on_the_link).filter(|(record, frame)| record[..] != frame[..]).count();
    assert_eq!(moved, 0, "records at another place in the history than their frame on the link");
}

#[tokio::test]
async fn enabling_an_enabled_link_keeps_the_connection() {
    let gds = gds().await;
    gds.core.link.set_enabled(true);
    gds.receive(&[0, 1]).await;
    gds.receive(&[0, 2]).await;
    let states: Vec<_> = gds.records(&["gds.status"]).await.iter().map(|r| r.body["link"].clone()).collect();
    assert_eq!(states, ["connected"], "the link was closed and opened again");
}

#[tokio::test]
async fn link_reconnects_after_the_peer_closes() {
    let gds = gds().await;
    gds.link.close();
    gds.wait_for_link(groundkit_core::LinkState::Disconnected).await;
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    gds.receive(&[0, 1]).await;
    assert_eq!(gds.records(&["t.packet"]).await.len(), 1);
}

#[tokio::test]
async fn a_panicking_handler_is_contained_and_reported() {
    let gds = FakeGds::start(&[&TestPlugin, &FaultyPlugin], empty_dictionary()).await.unwrap();
    gds.receive(&[0, 1]).await;
    let mut faults = gds.core.records.subscribe(Filter::kinds(&[KIND_PLUGIN_FAULT]), Some(0));
    let fault = faults.next().await.unwrap();
    assert_eq!(fault.body, json!({"plugin": "faulty", "message": "handler bug"}));
    let status = gds.core.status.snapshot();
    assert_eq!(status["plugins"]["faulty"]["state"], "faulted");
    assert_eq!(status["plugins"]["faulty"]["fault"], "handler bug");
    // The rest keeps working.
    gds.receive(&[0, 1]).await;
    assert_eq!(gds.records(&["t.packet"]).await.len(), 2);
}

#[tokio::test]
async fn invalid_queries_are_rejected() {
    let gds = gds().await;
    let filter = FieldFilter { field: "nope".into(), op: Op::Eq, value: json!(1) };
    let query = Query { filters: vec![filter], ..Default::default() };
    assert!(matches!(gds.core.records.query(query).await, Err(Error::Invalid(_))));
}

/// Memory storage whose `append` fails while the flag is set.
struct FlakyStorage(groundkit_core::MemoryStorage, std::sync::atomic::AtomicBool);

#[async_trait]
impl Storage for FlakyStorage {
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        self.0.open(cfg).await
    }
    async fn append(&self, batch: &[Record]) -> Result<()> {
        match self.1.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err(Error::storage("disk full")),
            false => self.0.append(batch).await,
        }
    }
    async fn query(&self, q: &Query) -> Result<Page> {
        self.0.query(q).await
    }
    async fn latest(&self, q: &Query) -> Result<Page> {
        self.0.latest(q).await
    }
    async fn runs(&self) -> Result<Vec<RunInfo>> {
        self.0.runs().await
    }
    async fn close(&self) -> Result<()> {
        self.0.close().await
    }
}

#[tokio::test]
async fn storage_failure_is_broadcast_unstored_and_reported_on_recovery() {
    let kinds = [
        KindSpec::new("t.data", "test"),
        KindSpec::new(KIND_STORAGE_GAP, "gap"),
        KindSpec::new(KIND_STORAGE_RECOVERED, "recovered"),
    ];
    let storage = Arc::new(FlakyStorage(Default::default(), true.into()));
    let run = storage.open(&StorageConfig { kinds: kinds.to_vec(), ..Default::default() }).await.unwrap();
    let status = Status::default();
    let records = Records::start(storage.clone(), &run, &kinds, status.clone());
    let mut live = records.subscribe(Filter::default(), None);

    records.publish(NewRecord::new("t.data", json!(1))).await.unwrap();
    let lost = live.next().await.unwrap();
    assert_eq!((lost.seq, lost.stored), (1, false));
    assert!(status.snapshot()["storage"]["state"].as_str().unwrap().starts_with("failed"));

    storage.1.store(false, std::sync::atomic::Ordering::SeqCst);
    records.publish(NewRecord::new("t.data", json!(2))).await.unwrap();
    let after: Vec<_> = [live.next().await, live.next().await, live.next().await].into_iter().flatten().collect();
    assert_eq!(
        after.iter().map(|r| (r.kind.as_str(), r.stored)).collect::<Vec<_>>(),
        [("t.data", true), (KIND_STORAGE_GAP, true), (KIND_STORAGE_RECOVERED, true)]
    );
    assert_eq!(after[1].body, json!({"first_seq": "1", "last_seq": "1"}));
    assert_eq!(status.snapshot()["storage"]["state"], "ok");
    // A replay from the start crosses the gap and is told about it.
    let replay = records.query(Query::default()).await.unwrap();
    assert_eq!(replay.records.iter().map(|r| r.seq).collect::<Vec<_>>(), [2, 3, 4]);
}

/// Never ends by itself and does not look at the shutdown token; says when it is dropped.
struct DeafHandler(Option<tokio::sync::oneshot::Sender<()>>);

impl Drop for DeafHandler {
    fn drop(&mut self) {
        let _ = self.0.take().map(|dropped| dropped.send(()));
    }
}

#[async_trait]
impl Handler for DeafHandler {
    fn subscription(&self) -> Filter {
        Filter::kinds(&["t.packet"])
    }
    async fn run(self: Box<Self>, _: Context, _: RecordStream) -> Result<()> {
        std::future::pending().await
    }
}

/// A plugin whose handler is built by the function given.
struct HandlerPlugin(HandlerFactory);

impl Plugin for HandlerPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "handler", version: "1", requires_kinds: vec!["t.packet"], ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_handler(self.0.clone())
    }
}

#[tokio::test]
async fn stopping_ends_a_handler_that_does_not_stop_by_itself() {
    let (dropped, ended) = tokio::sync::oneshot::channel();
    let dropped = std::sync::Mutex::new(Some(dropped));
    let plugin = HandlerPlugin(Arc::new(move |_| Ok(Box::new(DeafHandler(dropped.lock().unwrap().take())))));
    let gds = FakeGds::start(&[&TestPlugin, &plugin], empty_dictionary()).await.unwrap();
    gds.core.stop().await.unwrap();
    // The handler itself is gone, not only the task that watched it.
    ended.await.unwrap();
}

/// Memory storage that counts the runs it was asked to begin.
#[derive(Default)]
struct CountingStorage(groundkit_core::MemoryStorage, std::sync::atomic::AtomicUsize);

#[async_trait]
impl Storage for CountingStorage {
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.0.open(cfg).await
    }
    async fn append(&self, batch: &[Record]) -> Result<()> {
        self.0.append(batch).await
    }
    async fn query(&self, q: &Query) -> Result<Page> {
        self.0.query(q).await
    }
    async fn latest(&self, q: &Query) -> Result<Page> {
        self.0.latest(q).await
    }
    async fn runs(&self) -> Result<Vec<RunInfo>> {
        self.0.runs().await
    }
    async fn close(&self) -> Result<()> {
        self.0.close().await
    }
}

struct CountingPlugin(Arc<CountingStorage>);

impl Plugin for CountingPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "counting", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_storage("counting", self.0.clone())
    }
}

#[tokio::test]
async fn a_handler_that_cannot_be_built_refuses_the_start_before_a_run_begins() {
    let storage = Arc::new(CountingStorage::default());
    let refusing = HandlerPlugin(Arc::new(|_| Err(Error::Config("limit: not a number".into()))));
    let config = Config { storage: "counting".into(), ..FakeGds::config() };
    let plugins: [&dyn Plugin; 3] = [&TestPlugin, &CountingPlugin(storage.clone()), &refusing];
    let refused = FakeGds::start_with(&plugins, empty_dictionary(), config).await.err().expect("refused");
    assert_eq!(refused.to_string(), "configuration: [plugins.handler] limit: not a number");
    assert_eq!(storage.1.load(std::sync::atomic::Ordering::SeqCst), 0, "no run was begun");
}

#[test]
fn a_number_of_seconds_too_large_to_wait_is_refused() {
    assert_eq!(seconds("timeout", 1.5).unwrap(), std::time::Duration::from_millis(1500));
    // 1e19 s is a duration, and one no clock can add to now.
    for bad in [1e300, 1e19, -1.0, f64::NAN, f64::INFINITY] {
        let refused = seconds("timeout", bad).unwrap_err().to_string();
        assert!(refused.contains("timeout"), "{refused}");
    }
}

#[test]
fn a_listener_other_machines_reach_has_a_warning() {
    let warning = |address: &str| exposure_warning("--bind", address.parse().unwrap(), "anyone can command");
    assert_eq!(warning("127.0.0.1:5000"), None);
    assert_eq!(warning("[::1]:5000"), None);
    for exposed in ["0.0.0.0:5000", "192.0.2.7:5000", "[::]:5000"] {
        let text = warning(exposed).unwrap();
        assert!(text.contains(exposed) && text.contains("no sign-in") && text.contains("anyone can command"), "{text}");
    }
}
