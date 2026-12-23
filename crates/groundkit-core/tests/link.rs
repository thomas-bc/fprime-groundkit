//! The link under failure: writes that fail or never finish, connection errors, adapter
//! faults, read sizes, and stopping the core.

use groundkit_core::testing::{empty_dictionary, FakeGds, LengthFraming, Writes};
use groundkit_core::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Passthrough;

impl Decoder for Passthrough {
    fn matches(&self) -> PacketMatch {
        PacketMatch::default()
    }
    fn decode(&self, packet: &[u8], _: &PacketMeta, _: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        match packet.first() {
            // A packet the decoder has nothing to say of.
            Some(0xDD) => Ok(vec![]),
            Some(0xEE) => Err(DecodeError("not a packet of the test".into())),
            _ => Ok(vec![NewRecord::new("t.packet", json!({"len": packet.len()}))]),
        }
    }
}

/// Never returns and ignores the shutdown signal.
struct StuckHandler;

#[async_trait]
impl Handler for StuckHandler {
    fn subscription(&self) -> Filter {
        Filter::kinds(&["t.packet"])
    }
    async fn run(self: Box<Self>, _: Context, _records: RecordStream) -> Result<()> {
        std::future::pending().await
    }
}

/// Publishes one record when told to stop.
struct LastWordHandler;

#[async_trait]
impl Handler for LastWordHandler {
    fn subscription(&self) -> Filter {
        Filter::kinds(&["t.packet"])
    }
    async fn run(self: Box<Self>, mut ctx: Context, _records: RecordStream) -> Result<()> {
        ctx.shutdown.cancelled().await;
        ctx.records.publish(NewRecord::new("t.packet", json!({"last": true}))).await?;
        Ok(())
    }
}

struct TestPlugin {
    stuck: bool,
    /// How many times the adapter factory of `broken` was called.
    built: Arc<AtomicUsize>,
}

impl TestPlugin {
    fn new(stuck: bool) -> TestPlugin {
        TestPlugin { stuck, built: Default::default() }
    }
}

impl Plugin for TestPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "test", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec::new("t.packet", ""))?;
        reg.add_decoder(Arc::new(|_| Ok(Box::new(Passthrough))))?;
        reg.add_handler(Arc::new(|_| Ok(Box::new(LastWordHandler))))?;
        if self.stuck {
            reg.add_handler(Arc::new(|_| Ok(Box::new(StuckHandler))))?;
        }
        let built = self.built.clone();
        reg.add_adapter(
            "broken",
            // Built at startup, panics, and cannot be built again.
            Arc::new(move |_| match built.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(Box::new(PanickingAdapter)),
                _ => Err(Error::link("no such device")),
            }),
        )?;
        reg.add_adapter("waits", Arc::new(|_| Ok(Box::new(WaitingAdapter))))?;
        reg.add_framing_profile("none", &[])?;
        reg.add_adapter("panics", Arc::new(|_| Ok(Box::new(PanickingAdapter))))
    }
}

/// Listens and is never connected to.
struct WaitingAdapter;

#[async_trait]
impl Adapter for WaitingAdapter {
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)> {
        std::future::pending().await
    }
}

struct PanickingAdapter;

#[async_trait]
impl Adapter for PanickingAdapter {
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)> {
        panic!("adapter bug")
    }
    fn warning(&self) -> Option<String> {
        Some("the adapter is a test".into())
    }
}

async fn gds() -> FakeGds {
    FakeGds::start(&[&TestPlugin::new(false)], empty_dictionary()).await.unwrap()
}

async fn status_records(gds: &FakeGds) -> Vec<serde_json::Value> {
    gds.records(&[KIND_STATUS]).await.into_iter().map(|r| r.body).collect()
}

#[tokio::test]
async fn a_write_that_never_finishes_fails_the_send_and_drops_the_connection() {
    let gds = gds().await;
    gds.core.link.set_write_timeout(Duration::from_millis(50));
    gds.link.set_writes(Writes::Stall);
    let sent = gds.core.uplink.send_packet(&[1, 2], &PacketMeta::default(), "tester", true).await;
    assert_eq!(sent, Err(SendError::Failed("write timed out".into())));
    // Half a frame may be on the link: the writer is gone and the link reconnects.
    let status = status_records(&gds).await;
    assert_eq!(status[1], json!({"link": "disconnected", "peer": null, "error": "write timed out"}));
    gds.link.set_writes(Writes::Accept);
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    gds.core.uplink.send_packet(&[3], &PacketMeta::default(), "tester", true).await.unwrap();
    assert_eq!(gds.link.sent(), [LengthFraming::frame(&[3])]);

    let records = gds.records(&[KIND_RAW_SENT]).await;
    assert_eq!(
        records[0].body,
        json!({"length": 2, "client": "tester", "outcome": "failed", "reason": "write timed out"})
    );
    assert_eq!(records[1].body["outcome"], "sent");
}

#[tokio::test]
async fn a_write_error_is_a_failed_send_and_a_status_record() {
    let gds = gds().await;
    gds.link.set_writes(Writes::Fail);
    let sent = gds.core.uplink.send_packet(&[1], &PacketMeta::default(), "tester", false).await;
    assert_eq!(sent, Err(SendError::Failed("write failed: broken pipe".into())));
    gds.link.set_writes(Writes::Accept);
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    let status = status_records(&gds).await;
    assert_eq!(status[0], json!({"link": "connected", "peer": "scripted", "error": null}));
    assert_eq!(status[1]["error"], "write failed: broken pipe");
    assert_eq!(status[2]["link"], "connected");
    assert_eq!(gds.records(&[KIND_RAW_SENT]).await[0].body["outcome"], "failed");
}

#[tokio::test(start_paused = true)]
async fn a_connection_error_is_in_the_status_and_recorded_once() {
    let gds = gds().await;
    gds.link.fail_connect(Some("address in use"));
    gds.link.close();
    for _ in 0..3000 {
        if gds.core.status.snapshot()["link"]["error"] == "address in use" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(
        gds.core.status.snapshot()["link"],
        json!({"state": "disconnected", "peer": null, "error": "address in use", "last_received": null})
    );
    // A second failed attempt with the same error adds no record.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let errors: Vec<_> = status_records(&gds).await.into_iter().filter(|s| s["error"] == "address in use").collect();
    assert_eq!(errors.len(), 1);
    gds.link.fail_connect(None);
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    assert_eq!(gds.core.status.snapshot()["link"]["error"], json!(null));
}

#[tokio::test]
async fn one_read_takes_what_the_link_has() {
    let gds = gds().await;
    gds.receive(&[0, 1]).await;
    let reads = || gds.core.status.snapshot()["counters"]["link_reads"].as_u64().unwrap();
    let before = reads();
    // The buffer was emptied by the first read: the next must still take 20,000 bytes at once.
    gds.receive(&vec![7; 20_000]).await;
    assert_eq!(reads() - before, 1);
    assert_eq!(gds.records(&["t.packet"]).await[1].body["len"], 20_000);
}

/// LNK-12: the status has the time of the last received data, kept when the link is lost.
#[tokio::test]
async fn the_status_has_the_time_of_the_last_received_data() {
    let gds = gds().await;
    let last = || gds.core.status.snapshot()["link"]["last_received"].clone();
    assert_eq!(last(), json!(null));
    let before = Timestamp::now();
    gds.receive(&[0, 1]).await;
    let first = Timestamp::from_iso(last().as_str().expect("a time once data was received")).unwrap();
    assert!(before <= first && first <= Timestamp::now(), "{first:?}");
    gds.receive(&[0, 2]).await;
    let second = Timestamp::from_iso(last().as_str().unwrap()).unwrap();
    assert!(first <= second && second <= Timestamp::now(), "{second:?}");
    gds.link.close();
    gds.wait_for_link(LinkState::Disconnected).await;
    assert_eq!(last(), json!(second.to_iso()));
}

/// LNK-22: a link enabled again waits for a connection, and says so before anything connects.
#[tokio::test]
async fn a_link_enabled_again_is_disconnected_until_something_connects() {
    let config = Config { comm: "waits".into(), framing: "length".into(), ..FakeGds::config() };
    let gds = FakeGds::start_with(&[&TestPlugin::new(false)], empty_dictionary(), config).await.unwrap();
    assert_eq!(gds.core.status.link(), LinkState::Disconnected);
    gds.core.link.set_enabled(false);
    gds.wait_for_link(LinkState::Disabled).await;
    gds.core.link.set_enabled(true);
    gds.wait_for_link(LinkState::Disconnected).await;
    let states: Vec<_> = status_records(&gds).await.iter().map(|s| s["link"].clone()).collect();
    assert_eq!(states, ["disabled", "disconnected"]);
}

#[tokio::test(start_paused = true)]
async fn an_adapter_factory_that_fails_is_reported_once_under_its_plugin_and_retried() {
    let plugin = TestPlugin::new(false);
    let config = Config { comm: "broken".into(), framing: "length".into(), ..FakeGds::config() };
    let gds = FakeGds::start_with(&[&plugin], empty_dictionary(), config).await.unwrap();
    // Built again after 1 s and after 2 s more: two failed attempts, one report.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert_eq!(plugin.built.load(Ordering::SeqCst), 3);
    let faults: Vec<_> = gds.records(&[KIND_PLUGIN_FAULT]).await.into_iter().map(|r| r.body).collect();
    assert_eq!(
        faults,
        [json!({"plugin": "test", "message": "adapter bug"}), json!({"plugin": "test", "message": "no such device"}),]
    );
    assert_eq!(gds.core.status.snapshot()["link"]["error"], "no such device");
}

#[tokio::test(start_paused = true)]
async fn a_panicking_adapter_is_reported_under_its_plugin() {
    let config = Config { comm: "panics".into(), framing: "length".into(), ..FakeGds::config() };
    let gds = FakeGds::start_with(&[&TestPlugin::new(false)], empty_dictionary(), config).await.unwrap();
    // What the adapter warns of is in the status from the start.
    assert_eq!(gds.core.status.snapshot()["warnings"], json!(["the adapter is a test"]));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let faults = gds.records(&[KIND_PLUGIN_FAULT]).await;
    assert_eq!(faults[0].body, json!({"plugin": "test", "message": "adapter bug"}));
    assert_eq!(gds.core.status.snapshot()["plugins"]["test"]["state"], "faulted");
}

#[tokio::test]
async fn stop_waits_for_handlers_then_closes_storage() {
    let gds = gds().await;
    gds.receive(&[0, 1]).await;
    let started = Instant::now();
    gds.core.stop().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1), "nothing was stuck");
    // What a handler published on its way out was written before storage closed.
    let query = Query { kinds: vec!["t.packet".into()], limit: 100, ..Default::default() };
    let storage = &gds.core.registry.storages["memory"].1;
    let stored = storage.query(&query).await.unwrap().records;
    assert_eq!(stored.last().unwrap().body, json!({"last": true}));
}

/// LNK-11: a request still open when the GDS stops is refused before a byte is written, since its record
/// would not be kept; one written before the stop has its record in storage.
#[tokio::test]
async fn a_send_after_the_stop_is_refused_and_writes_nothing() {
    let gds = gds().await;
    gds.core.uplink.send_packet(&[1], &PacketMeta::default(), "tester", true).await.unwrap();
    gds.core.stop().await.unwrap();
    let late = gds.core.uplink.send_packet(&[2], &PacketMeta::default(), "tester", true).await;
    assert_eq!(late, Err(SendError::Stopping));
    assert_eq!(gds.link.sent().len(), 1, "written to the link after the stop");
    let query = Query { kinds: vec![KIND_RAW_SENT.into()], limit: 100, ..Default::default() };
    let stored = gds.core.registry.storages["memory"].1.query(&query).await.unwrap().records;
    assert_eq!(stored.len(), 1, "a record for each write: {stored:?}");
}

#[tokio::test]
async fn stop_does_not_wait_for_ever_for_a_stuck_handler() {
    let gds = FakeGds::start(&[&TestPlugin::new(true)], empty_dictionary()).await.unwrap();
    let started = Instant::now();
    gds.core.stop().await.unwrap();
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(5), "{took:?}");
}

async fn gds_with(config: Config) -> FakeGds {
    let config = Config { comm: "scripted".into(), ..config };
    FakeGds::start_with(&[&TestPlugin::new(false)], empty_dictionary(), config).await.unwrap()
}

async fn lengths(gds: &FakeGds, count: usize) -> Vec<serde_json::Value> {
    let mut stream = gds.core.records.subscribe(Filter::kinds(&["t.packet"]), Some(0));
    let mut out = Vec::new();
    while out.len() < count {
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
        out.push(next.expect("a record in time").unwrap().body["len"].clone());
    }
    out
}

#[tokio::test]
async fn without_a_framing_layer_each_read_is_a_packet_and_each_packet_a_write() {
    let gds = gds_with(Config { framing: "none".into(), ..FakeGds::config() }).await;
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    gds.link.push(&[1, 2, 3]);
    assert_eq!(lengths(&gds, 1).await, [json!(3)]);
    gds.core.uplink.send_packet(&[9, 8], &PacketMeta::default(), "tester", false).await.unwrap();
    assert_eq!(gds.link.sent(), [&[9u8, 8][..]]);
}

#[tokio::test]
async fn two_framing_layers_are_applied_outermost_first_in_both_directions() {
    let layers = vec!["length".to_string(), "length".to_string()];
    let gds = gds_with(Config { framing: "length".into(), framing_layers: layers, ..FakeGds::config() }).await;
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    // One outer frame holding two inner frames, delivered in two reads.
    let inner = [LengthFraming::frame(&[1, 2, 3]), LengthFraming::frame(&[4])].concat();
    let outer = LengthFraming::frame(&inner);
    gds.link.push(&outer[..4]);
    gds.link.push(&outer[4..]);
    assert_eq!(lengths(&gds, 2).await, [json!(3), json!(1)]);
    gds.core.uplink.send_packet(&[7], &PacketMeta::default(), "tester", false).await.unwrap();
    assert_eq!(gds.link.sent(), [LengthFraming::frame(&LengthFraming::frame(&[7]))]);
}

#[tokio::test]
async fn records_received_before_the_link_closes_are_kept_across_the_reconnection() {
    let gds = gds().await;
    gds.receive(&[0, 1]).await;
    gds.link.close();
    gds.wait_for_link(groundkit_core::LinkState::Disconnected).await;
    gds.wait_for_link(groundkit_core::LinkState::Connected).await;
    gds.receive(&[0, 1, 2]).await;
    assert_eq!(lengths(&gds, 2).await, [json!(2), json!(3)]);
    let states: Vec<_> = status_records(&gds).await.iter().map(|s| s["link"].clone()).collect();
    assert_eq!(states, ["connected", "disconnected", "connected"]);
}

async fn counted(gds: &FakeGds, counter: &str, value: u64) {
    for _ in 0..5000 {
        if gds.core.status.snapshot()["counters"][counter] == json!(value) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("{counter} did not reach {value}: {}", gds.core.status.snapshot()["counters"]);
}

/// The `raw.discarded` records and the counter after 4 bytes of a frame of 5 were received and the
/// connection was ended by `end`.
async fn discarded_after(end: &str) -> (Vec<(Vec<u8>, serde_json::Value)>, serde_json::Value) {
    let gds = gds().await;
    gds.link.push(&[0, 5, 0xAA, 0xBB]);
    counted(&gds, "bytes_received", 4).await;
    match end {
        "the peer" => {
            gds.link.close();
            gds.wait_for_link(LinkState::Disconnected).await;
        }
        "the link switch" => {
            gds.core.link.set_enabled(false);
            gds.wait_for_link(LinkState::Disabled).await;
            gds.core.link.set_enabled(true);
        }
        "a failed write" => {
            gds.link.set_writes(Writes::Fail);
            let sent = gds.core.uplink.send_packet(&[1], &PacketMeta::default(), "tester", false).await;
            assert!(sent.is_err(), "{sent:?}");
            gds.link.set_writes(Writes::Accept);
        }
        _ => unreachable!(),
    }
    gds.wait_for_link(LinkState::Connected).await;
    // The next connection starts at a frame: the 4 bytes are not put before it.
    gds.receive(&[0, 1]).await;
    let discarded = gds.records(&[KIND_DISCARDED]).await;
    (
        discarded.into_iter().map(|r| (r.raw.to_vec(), r.body)).collect(),
        gds.core.status.snapshot()["counters"]["bytes_discarded"].clone(),
    )
}

fn the_start_of_the_frame() -> (Vec<(Vec<u8>, serde_json::Value)>, serde_json::Value) {
    let reason = json!({"reason": "connection ended before the rest of the frame"});
    (vec![(vec![0, 5, 0xAA, 0xBB], reason)], json!(4))
}

#[tokio::test]
async fn the_start_of_a_frame_is_discarded_when_the_peer_closes_the_connection() {
    assert_eq!(discarded_after("the peer").await, the_start_of_the_frame());
}

#[tokio::test]
async fn the_start_of_a_frame_is_discarded_when_the_link_is_switched_off() {
    assert_eq!(discarded_after("the link switch").await, the_start_of_the_frame());
}

#[tokio::test]
async fn the_start_of_a_frame_is_discarded_when_a_write_fails() {
    assert_eq!(discarded_after("a failed write").await, the_start_of_the_frame());
}

async fn discarded(gds: &FakeGds, bytes: u64) {
    let counter = || gds.core.status.snapshot()["counters"]["bytes_discarded"].as_u64().unwrap_or(0);
    tokio::time::timeout(Duration::from_secs(5), async {
        while counter() < bytes {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the bytes are discarded in time");
}

#[tokio::test]
async fn a_link_that_delivers_bytes_and_no_packet_warns_of_the_framing() {
    let warnings = |gds: &FakeGds| gds.core.status.snapshot()["warnings"].as_array().unwrap().clone();
    // A zero length is no frame of the test framing: the read is discarded.
    let noise = [0u8; 600];
    let gds = gds().await;
    gds.link.push(&noise);
    discarded(&gds, 600).await;
    assert!(warnings(&gds).is_empty(), "not yet: {:?}", warnings(&gds));
    gds.link.push(&noise);
    discarded(&gds, 1200).await;
    let all = warnings(&gds);
    assert!(
        all.len() == 1
            && all[0].as_str().unwrap().contains("hold no packet")
            && all[0].as_str().unwrap().contains("--framing"),
        "{all:?}"
    );

    // Noise after a packet is not the wrong framing.
    let gds = gds_after_packet().await;
    gds.link.push(&noise);
    gds.link.push(&noise);
    discarded(&gds, 1200).await;
    assert!(warnings(&gds).is_empty(), "{:?}", warnings(&gds));
}

async fn counter_reaches(gds: &FakeGds, name: &str, value: u64) {
    let counter = || gds.core.status.snapshot()["counters"][name].as_u64().unwrap_or(0);
    tokio::time::timeout(Duration::from_secs(5), async {
        while counter() < value {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} did not reach {value}"));
}

/// A wrong framing does not always discard: it may wait for the rest of a frame that is none, or give
/// "packets" that no decoder decodes.
#[tokio::test]
async fn a_link_that_delivers_bytes_and_nothing_decoded_warns_of_the_framing() {
    let warnings = |gds: &FakeGds| gds.core.status.snapshot()["warnings"].as_array().unwrap().clone();
    let warned = |gds: &FakeGds| {
        let all = warnings(gds);
        let text = all.first().and_then(|warning| warning.as_str()).unwrap_or_default();
        all.len() == 1 && ["first 8192 bytes", "--framing", "dictionary"].iter().all(|said| text.contains(said))
    };
    // One "packet" that is not decoded, then the start of a frame of 65535 bytes: nothing is discarded.
    let wrong = gds().await;
    wrong.receive(&[0xEE, 1]).await;
    wrong.link.push(&[0xFF, 0xFF]);
    wrong.link.push(&[0u8; 4000]);
    counter_reaches(&wrong, "bytes_received", 4006).await;
    assert!(warnings(&wrong).is_empty(), "not yet: {:?}", warnings(&wrong));
    wrong.link.push(&[0u8; 5000]);
    counter_reaches(&wrong, "bytes_received", 9006).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !warned(&wrong) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no warning: {:?}", warnings(&wrong)));
    assert_eq!(wrong.core.status.snapshot()["counters"]["bytes_discarded"].as_u64().unwrap_or(0), 0);

    // The same bytes after a decoded packet are a long frame, not the wrong framing: after one that gave a
    // record, and after one of which the decoder had nothing to record.
    for first in [[0, 1], [0xDD, 1]] {
        let later = gds().await;
        later.receive(&first).await;
        later.link.push(&[0xFF, 0xFF]);
        later.link.push(&[0u8; 9000]);
        counter_reaches(&later, "bytes_received", 9006).await;
        later.link.push(&[0u8; 100]);
        counter_reaches(&later, "bytes_received", 9106).await;
        assert!(warnings(&later).is_empty(), "{first:?}: {:?}", warnings(&later));
    }
}

#[tokio::test]
async fn packets_not_decoded_among_decoded_ones_warn_of_the_dictionary_once() {
    let warnings = |gds: &FakeGds| gds.core.status.snapshot()["warnings"].as_array().unwrap().clone();
    let stale = gds().await;
    // Alone, a packet that is not decoded may be of a wrong framing: that warning is the one above.
    stale.receive(&[0xEE, 1]).await;
    assert!(warnings(&stale).is_empty(), "{:?}", warnings(&stale));
    stale.receive(&[0, 1]).await;
    for _ in 0..2 {
        stale.receive(&[0xEE, 1]).await;
    }
    let said = warnings(&stale);
    assert_eq!(said.len(), 1, "{said:?}");
    let text = said[0].as_str().unwrap();
    assert!(text.contains("this dictionary") && text.contains("kind.gk.decode_error"), "{text}");
}

async fn gds_after_packet() -> FakeGds {
    let gds = gds().await;
    gds.receive(&[0, 1]).await;
    gds
}

#[tokio::test]
async fn a_send_whose_caller_goes_away_during_the_write_is_recorded_and_drops_the_connection() {
    let gds = gds().await;
    gds.core.link.set_write_timeout(Duration::from_millis(50));
    gds.link.set_writes(Writes::Stall);
    {
        let meta = PacketMeta::default();
        let send = std::pin::pin!(gds.core.uplink.send_packet(&[1, 2], &meta, "tester", true));
        // Polled once, the send is in the write that does not finish; then its caller drops it.
        tokio::select! {
            biased;
            sent = send => panic!("the send ended: {sent:?}"),
            _ = std::future::ready(()) => {}
        }
    }
    let failed = json!({"length": 2, "client": "tester", "outcome": "failed", "reason": "write timed out"});
    for _ in 0..5000 {
        if !gds.records(&[KIND_RAW_SENT]).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let bodies: Vec<_> = gds.records(&[KIND_RAW_SENT]).await.into_iter().map(|r| r.body).collect();
    assert_eq!(bodies, [failed]);
    assert_eq!(status_records(&gds).await[1]["error"], "write timed out");
}

#[tokio::test]
async fn a_write_given_up_part_way_drops_the_connection() {
    let gds = gds().await;
    gds.link.set_writes(Writes::Stall);
    let meta = PacketMeta::default();
    let write = gds.core.link.write_packet(&[1, 2], &meta);
    assert!(tokio::time::timeout(Duration::from_millis(20), write).await.is_err(), "the write ended");
    gds.link.set_writes(Writes::Accept);
    assert_eq!(status_records(&gds).await[1]["error"], "write abandoned");
    gds.wait_for_link(LinkState::Connected).await;
    gds.core.link.write_packet(&[3], &meta).await.unwrap();
    assert_eq!(gds.link.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_records_of_sends_made_at_once_are_in_the_order_of_the_link() {
    let gds = Arc::new(gds().await);
    let senders = (0..8u8).map(|sender| {
        let gds = gds.clone();
        tokio::spawn(async move {
            for n in 0..2000u16 {
                let packet = [&[sender][..], &n.to_be_bytes()].concat();
                gds.core.uplink.send_packet(&packet, &PacketMeta::default(), "tester", true).await.unwrap();
            }
        })
    });
    for sender in senders.collect::<Vec<_>>() {
        sender.await.unwrap();
    }
    let on_the_link = gds.link.sent();
    gds.core.records.flush().await;
    let mut recorded = Vec::new();
    let mut query = Query { kinds: vec![KIND_RAW_SENT.into()], limit: 1000, ..Default::default() };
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
