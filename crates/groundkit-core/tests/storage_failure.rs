//! The storage failure path of the pipeline (STO-9), on a storage that fails or hangs.

use groundkit_core::testing::{Fault, FaultyStorage};
use groundkit_core::*;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

async fn start() -> (Arc<FaultyStorage>, Records, Status) {
    let registry = Registry::new();
    let mut kinds = registry.kinds.clone();
    kinds.push(KindSpec::new("t.kind", ""));
    kinds.push(KindSpec { transient: true, ..KindSpec::new("t.transient", "") });
    let storage = Arc::new(FaultyStorage::default());
    let run = storage.open(&StorageConfig { kinds: kinds.clone(), ..Default::default() }).await.unwrap();
    let status = Status::default();
    let options = PipelineOptions { commit_timeout: Duration::from_millis(100), read_only: false };
    let records = Records::start_with(storage.clone(), &run, &kinds, status.clone(), options);
    (storage, records, status)
}

async fn publish(records: &Records, n: u64) -> u64 {
    records.publish(NewRecord::new("t.kind", json!({"n": n}))).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_failing_storage_gives_unstored_records_then_a_gap_and_a_recovery() {
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(live.next().await.unwrap().stored);

    storage.set(Fault::Fail);
    assert_eq!(publish(&records, 2).await, 2);
    // Still delivered live, marked as not stored.
    let lost = live.next().await.unwrap();
    assert_eq!((lost.seq, lost.stored), (2, false));
    assert!(status.snapshot()["storage"]["state"].as_str().unwrap().starts_with("failed"));
    assert_eq!(publish(&records, 3).await, 3);
    assert!(!live.next().await.unwrap().stored);
    // Publishing does not wait while storage is failed, and an uplink record never waits.
    assert_eq!(records.publish_uplink(NewRecord::new("t.kind", json!({}))).unwrap(), 4);
    assert!(!live.next().await.unwrap().stored);

    storage.set(Fault::None);
    assert_eq!(publish(&records, 5).await, 5);
    let stored = live.next().await.unwrap();
    assert_eq!((stored.seq, stored.stored), (5, true));
    // The gap and the recovery are records, with the numbers of what was lost.
    let gap = live.next().await.unwrap();
    assert_eq!(gap.kind, KIND_STORAGE_GAP);
    assert_eq!(gap.body, json!({"first_seq": "2", "last_seq": "4"}));
    assert_eq!(live.next().await.unwrap().kind, KIND_STORAGE_RECOVERED);
    records.flush().await;
    assert_eq!(status.snapshot()["storage"]["state"], "ok");
    // Sequence numbers are not reused and the lost records are not in storage.
    let page = records.query(Query::default()).await.unwrap();
    let seqs: Vec<u64> = page.records.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, [1, 5, 6, 7]);
}

#[tokio::test(start_paused = true)]
async fn a_commit_past_the_time_out_is_lost_only_if_storage_says_so() {
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Hang);
    assert_eq!(publish(&records, 1).await, 1);
    // Delivered live at the commit time-out, marked as not stored: storage is failed.
    let late = live.next().await.unwrap();
    assert_eq!((late.seq, late.stored), (1, false));
    assert!(status.snapshot()["storage"]["state"].as_str().unwrap().starts_with("failed: commit did not finish"));
    assert_eq!(publish(&records, 2).await, 2);
    assert!(!live.next().await.unwrap().stored);

    // The commit ends well after all: its record is stored and is not in the gap.
    storage.set(Fault::None);
    let gap = live.next().await.unwrap();
    assert_eq!((gap.kind.as_str(), &gap.body), (KIND_STORAGE_GAP, &json!({"first_seq": "2", "last_seq": "2"})));
    assert_eq!(live.next().await.unwrap().kind, KIND_STORAGE_RECOVERED);
    records.flush().await;
    let snapshot = status.snapshot();
    assert_eq!((&snapshot["storage"]["state"], &snapshot["storage"]["unstored"]), (&json!("ok"), &json!(1)));
    let page = records.query(Query::default()).await.unwrap();
    assert_eq!(page.records.iter().map(|r| r.seq).collect::<Vec<_>>(), [1, 3, 4]);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_joins_during_a_commit_past_the_time_out_is_given_its_records() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Hang);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(!live.next().await.unwrap().stored);
    // Record 1 was broadcast and is not yet in storage: neither the replay nor the live records have it.
    let mut joined = records.subscribe(Filter::default(), Some(0));
    assert_eq!(publish(&records, 2).await, 2);
    // The client is given it at once, then what is live, while the commit still hangs.
    let mut seen = Vec::new();
    while seen.len() < 3 {
        seen.push(match joined.next_item().await.unwrap() {
            StreamItem::Record(record) => (record.seq, record.stored),
            StreamItem::Live { seq } => (seq, true),
        });
    }
    assert_eq!(seen, [(1, false), (1, true), (2, false)]);
    // The commit ends well: record 1 is stored and is not sent again.
    storage.set(Fault::None);
    let gap = joined.next().await.unwrap();
    assert_eq!((gap.kind.as_str(), &gap.body), (KIND_STORAGE_GAP, &json!({"first_seq": "2", "last_seq": "2"})));
    assert_eq!(joined.next().await.unwrap().kind, KIND_STORAGE_RECOVERED);
    let stored: Vec<u64> = records.query(Query::default()).await.unwrap().records.iter().map(|r| r.seq).collect();
    assert_eq!(stored, [1, 3, 4]);
}

#[tokio::test(start_paused = true)]
async fn a_stream_of_one_kind_opened_while_storage_fails_is_told_of_the_gap() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(live.next().await.unwrap().stored);
    storage.set(Fault::Fail);
    assert_eq!(publish(&records, 2).await, 2);
    assert!(!live.next().await.unwrap().stored);
    // Record 2 was broadcast and is not stored: the stream reads it neither from storage nor live.
    let mut joined = records.subscribe(Filter::kinds(&["t.kind"]), Some(1));
    storage.set(Fault::None);
    assert_eq!(publish(&records, 3).await, 3);
    let mut seen = Vec::new();
    while seen.last().is_none_or(|(kind, _)| kind != KIND_STORAGE_GAP) {
        match joined.next_item().await.unwrap() {
            StreamItem::Record(record) => seen.push((record.kind.clone(), record.body.clone())),
            StreamItem::Live { seq } => assert_eq!(seq, 1),
        }
    }
    let gap = json!({"first_seq": "2", "last_seq": "2"});
    assert_eq!(seen, [("t.kind".to_string(), json!({"n": 3})), (KIND_STORAGE_GAP.to_string(), gap)]);
}

#[tokio::test(start_paused = true)]
async fn a_commit_past_the_time_out_that_fails_is_in_the_gap() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Hang);
    publish(&records, 1).await;
    assert!(!live.next().await.unwrap().stored);
    storage.set(Fault::Fail);
    publish(&records, 2).await;
    assert!(!live.next().await.unwrap().stored);
    storage.set(Fault::None);
    assert_eq!(publish(&records, 3).await, 3);
    assert!(live.next().await.unwrap().stored);
    assert_eq!(live.next().await.unwrap().body, json!({"first_seq": "1", "last_seq": "2"}));
}

#[tokio::test(start_paused = true)]
async fn a_storage_that_panics_is_a_failed_storage() {
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Panic);
    assert_eq!(publish(&records, 1).await, 1);
    let lost = live.next().await.unwrap();
    assert_eq!((lost.seq, lost.stored), (1, false));
    assert_eq!(status.snapshot()["storage"]["state"], "failed: storage panicked: storage bug");
    // The commit task is still there: the next batch is stored and the loss reported.
    storage.set(Fault::None);
    assert_eq!(publish(&records, 2).await, 2);
    assert!(live.next().await.unwrap().stored);
    assert_eq!(live.next().await.unwrap().body, json!({"first_seq": "1", "last_seq": "1"}));
    records.flush().await;
}

#[tokio::test(start_paused = true)]
async fn stopping_and_flushing_end_whatever_the_order() {
    // Many rounds: the commit task may end before or after `stop` asks for its flush.
    for _ in 0..200 {
        let (_, records, _) = start().await;
        publish(&records, 1).await;
        let stops = [records.clone(), records.clone()].map(|r| tokio::spawn(async move { r.stop().await }));
        for stop in stops {
            tokio::time::timeout(Duration::from_secs(5), stop).await.expect("stop did not return").unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), records.flush()).await.expect("flush after stop");
        assert_eq!(records.query(Query::default()).await.unwrap().records.len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn flushing_a_read_only_pipeline_returns() {
    let storage = Arc::new(FaultyStorage::default());
    let run = storage.open(&StorageConfig::default()).await.unwrap();
    let options = PipelineOptions { read_only: true, ..Default::default() };
    let records = Records::start_with(storage, &run, &[], Status::default(), options);
    tokio::time::timeout(Duration::from_secs(5), records.flush()).await.expect("flush did not return");
    tokio::time::timeout(Duration::from_secs(5), records.stop()).await.expect("stop did not return");
}

#[tokio::test(start_paused = true)]
async fn the_cursor_of_a_read_only_pipeline_is_the_last_record_stored() {
    let (storage, records, _) = start().await;
    let kinds = [KindSpec::new("t.kind", "")];
    let read_only = |run: &RunInfo| {
        let options = PipelineOptions { read_only: true, ..Default::default() };
        Records::start_with(storage.clone(), run, &kinds, Status::default(), options)
    };
    let run = storage.open(&StorageConfig { read_only: true, ..Default::default() }).await.unwrap();
    // A run without a record: the cursor is before its first number.
    let empty = read_only(&run);
    empty.seek_stored_end(&run).await.unwrap();
    assert_eq!(empty.cursor(), 0);
    for n in 1..=7 {
        publish(&records, n).await;
    }
    records.flush().await;
    let served = read_only(&run);
    assert_eq!(served.cursor(), 0);
    served.seek_stored_end(&run).await.unwrap();
    assert_eq!(served.cursor(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_subscriber_misses_no_record_when_uplink_records_join_a_backlog() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    // Hold the commit task on a first batch, then queue more than one batch of telemetry with
    // uplink records among it.
    storage.set(Fault::Hang);
    publish(&records, 0).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    storage.set(Fault::None);
    let mut last = 0;
    for n in 1..=1400 {
        last = match n % 100 {
            0 => records.publish_uplink(NewRecord::new("t.kind", json!({"uplink": true}))).unwrap(),
            _ => publish(&records, n).await,
        };
    }
    // Every number once, in order: none is skipped because a later one was delivered first.
    for expected in 1..=last {
        assert_eq!(live.next().await.unwrap().seq, expected);
    }
    records.flush().await;
    let page = records.query(Query { limit: 2000, ..Default::default() }).await.unwrap();
    assert!(page.records.iter().map(|r| r.seq).eq(1..=last));
}

#[tokio::test(start_paused = true)]
async fn a_hung_storage_holds_neither_live_delivery_nor_records_in_memory() {
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Hang);
    publish(&records, 0).await;
    assert!(!tokio::time::timeout(Duration::from_secs(2), live.next()).await.unwrap().unwrap().stored);
    // Storage is failed and still hangs on every batch offered to it. Five queues of records are
    // published and delivered in less than one commit time-out (100 ms a batch if they waited).
    let started = tokio::time::Instant::now();
    for n in 1..=5_000 {
        assert_eq!(publish(&records, n).await, n + 1);
    }
    for expected in 2..=5_001 {
        let record = tokio::time::timeout(Duration::from_secs(2), live.next()).await.unwrap().unwrap();
        assert_eq!((record.seq, record.stored), (expected, false));
    }
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    // What was lost is in the status: how many records, and which. The batch storage still holds
    // is not: whether it is lost is known when its commit ends.
    let snapshot = status.snapshot();
    assert_eq!(snapshot["storage"]["unstored"], 5_000);
    assert_eq!(snapshot["storage"]["gap"], json!({"first_seq": "2", "last_seq": "5001"}));

    storage.set(Fault::None);
    let gap = live.next().await.unwrap();
    assert_eq!((gap.kind.as_str(), &gap.body), (KIND_STORAGE_GAP, &json!({"first_seq": "2", "last_seq": "5001"})));
    assert!(gap.stored);
    assert_eq!(status.snapshot()["storage"]["unstored"], 5_000, "the count is of the whole run");
}

#[tokio::test(start_paused = true)]
async fn a_slow_storage_delays_a_record_by_no_more_than_the_commit_time_out() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    // A full queue behind a commit that does not end: publishers wait, but only until the time-out.
    storage.set(Fault::Hang);
    let started = tokio::time::Instant::now();
    for n in 0..3_000 {
        publish(&records, n).await;
    }
    for expected in 1..=3_000 {
        assert_eq!(live.next().await.unwrap().seq, expected);
    }
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_gap_record_that_is_lost_is_part_of_the_next_gap() {
    let (storage, records, _) = start().await;
    let mut live = records.subscribe(Filter::kinds(&["t.kind", KIND_STORAGE_GAP]), None);
    storage.set(Fault::Fail);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(!live.next().await.unwrap().stored);
    // Storage takes a record again, then fails on the gap record (2) and the recovery (3).
    storage.set(Fault::FailKind(KIND_STORAGE_GAP));
    assert_eq!(publish(&records, 2).await, 2);
    assert!(live.next().await.unwrap().stored);
    let gap = live.next().await.unwrap();
    assert_eq!((gap.seq, gap.stored, &gap.body), (3, false, &json!({"first_seq": "1", "last_seq": "1"})));
    storage.set(Fault::None);
    assert_eq!(publish(&records, 5).await, 5);
    assert!(live.next().await.unwrap().stored);
    // The gap that is stored names what the lost one named as well.
    let gap = live.next().await.unwrap();
    assert_eq!((gap.stored, &gap.body), (true, &json!({"first_seq": "1", "last_seq": "4"})));
    records.flush().await;
    let stored = records.query(Query { kinds: vec![KIND_STORAGE_GAP.into()], ..Default::default() }).await.unwrap();
    assert_eq!(stored.records.iter().map(|r| &r.body).collect::<Vec<_>>(), [&gap.body]);
}

#[tokio::test(start_paused = true)]
async fn a_batch_of_transient_records_only_is_no_recovery() {
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    storage.set(Fault::Fail);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(!live.next().await.unwrap().stored);
    // Nothing of this batch is written: that storage accepts it says nothing of storage.
    records.publish(NewRecord::new("t.transient", json!({}))).await.unwrap();
    assert_eq!(live.next().await.unwrap().kind, "t.transient");
    assert_eq!(publish(&records, 3).await, 3);
    let lost = live.next().await.unwrap();
    assert_eq!((lost.seq, lost.stored), (3, false));
    assert!(status.snapshot()["storage"]["state"].as_str().unwrap().starts_with("failed"));
    storage.set(Fault::None);
    assert_eq!(publish(&records, 4).await, 4);
    assert!(live.next().await.unwrap().stored);
    let gap = live.next().await.unwrap();
    assert_eq!((gap.kind.as_str(), &gap.body), (KIND_STORAGE_GAP, &json!({"first_seq": "1", "last_seq": "3"})));
}

#[tokio::test(start_paused = true)]
async fn an_uplink_over_a_read_only_pipeline_refuses_as_a_replay() {
    let storage = Arc::new(FaultyStorage::default());
    let run = storage.open(&StorageConfig::default()).await.unwrap();
    let options = PipelineOptions { read_only: true, ..Default::default() };
    let records = Records::start_with(storage, &run, &[], Status::default(), options);
    let link = groundkit_core::Link::new(Vec::new(), Status::default());
    let uplink = groundkit_core::Uplink::new(
        Vec::new(),
        Arc::new(groundkit_core::testing::empty_dictionary()),
        link,
        records,
        run.run,
    );
    assert!(uplink.read_only());
    let refused = uplink.send_packet(&[1], &Default::default(), "tester", false).await.unwrap_err();
    assert_eq!(refused, groundkit_core::SendError::ReadOnly);
    assert!(refused.to_string().contains("replays a stored run"), "{refused}");
}

/// A storage that does not answer a read (SQLite on a file system that takes no write) holds no request:
/// each read is refused as a storage failure after `READ_LIMIT`, however many were asked, the records go on
/// being stored and delivered, and a read is answered again once storage returns.
#[tokio::test(start_paused = true)]
async fn a_read_that_storage_does_not_answer_is_refused_after_a_bounded_wait() {
    let (storage, records, _status) = start().await;
    assert_eq!(publish(&records, 1).await, 1);
    records.flush().await;
    storage.set(Fault::ReadsHang);

    let (asked, limit) = (tokio::time::Instant::now(), Duration::from_secs(10));
    let refused = |answer: Error| {
        assert!(matches!(answer, Error::Storage(_)), "{answer:?}");
        assert_eq!(answer.to_string(), "storage did not answer the read in 10 s");
    };
    refused(records.query(Query::default()).await.expect_err("a query"));
    assert_eq!(asked.elapsed(), limit);
    refused(records.latest(Query::default()).await.expect_err("the latest"));
    refused(records.runs().await.expect_err("the runs"));
    refused(records.dictionary(1).await.map(|_| ()).expect_err("the dictionary"));
    // More reads than run at once: each is refused after the same wait, none waits for the ones before it.
    let asked = tokio::time::Instant::now();
    let many: Vec<_> = (0..40)
        .map(|_| {
            let records = records.clone();
            tokio::spawn(async move { records.query(Query::default()).await })
        })
        .collect();
    for answer in many {
        refused(answer.await.unwrap().expect_err("one of many queries"));
    }
    assert_eq!(asked.elapsed(), limit);

    let mut live = records.subscribe(Filter::default(), None);
    assert_eq!(publish(&records, 2).await, 2);
    assert!(live.next().await.unwrap().stored);

    storage.set(Fault::None);
    let page = records.query(Query::default()).await.unwrap();
    assert_eq!(page.records.iter().map(|r| r.seq).collect::<Vec<_>>(), [1, 2]);
}

/// The error lines of the log, as `message field=value ...`.
#[derive(Clone, Default)]
struct ErrorLog(Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::Subscriber for ErrorLog {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::ERROR
    }
    fn event(&self, event: &tracing::Event<'_>) {
        struct Line(String, String);
        impl tracing::field::Visit for Line {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                match field.name() {
                    "message" => self.0 = format!("{value:?}"),
                    name => self.1 += &format!(" {name}={value:?}"),
                }
            }
        }
        let mut line = Line(String::new(), String::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0 + &line.1);
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// A gap is a record, and a record needs storage: when storage is still failed at the stop, the database
/// has nothing that names the loss, and the log is the one place left to say it.
#[tokio::test(start_paused = true)]
async fn a_storage_still_failed_at_the_stop_leaves_the_lost_records_in_the_log() {
    let log = ErrorLog::default();
    let _logged = tracing::subscriber::set_default(log.clone());
    let (storage, records, status) = start().await;
    let mut live = records.subscribe(Filter::default(), None);
    assert_eq!(publish(&records, 1).await, 1);
    assert!(live.next().await.unwrap().stored);
    storage.set(Fault::Fail);
    for n in 2..=4 {
        assert_eq!(publish(&records, n).await, n);
        assert!(!live.next().await.unwrap().stored);
    }
    records.stop().await;
    assert_eq!(status.snapshot()["storage"]["gap"], json!({"first_seq": "2", "last_seq": "4"}));
    let lines = log.0.lock().unwrap().clone();
    let stopped: Vec<&String> =
        lines.iter().filter(|line| line.starts_with("stopped while storage is failed")).collect();
    assert_eq!(stopped.len(), 1, "{lines:?}");
    assert!(stopped[0].ends_with(" first_seq=2 last_seq=4 records=3"), "{lines:?}");
    // The database holds the record before the failure and no gap.
    storage.set(Fault::None);
    let page = records.query(Query { all_runs: true, ..Default::default() }).await.unwrap();
    assert_eq!(page.records.iter().map(|r| (r.seq, r.kind.as_str())).collect::<Vec<_>>(), [(1, "t.kind")]);
}

/// A storage that recovered before the stop has its gap as a record: the stop adds no line.
#[tokio::test(start_paused = true)]
async fn a_storage_that_recovered_before_the_stop_adds_no_line_to_the_log() {
    let log = ErrorLog::default();
    let _logged = tracing::subscriber::set_default(log.clone());
    let (storage, records, _status) = start().await;
    storage.set(Fault::Fail);
    publish(&records, 1).await;
    records.flush().await;
    storage.set(Fault::None);
    publish(&records, 2).await;
    records.stop().await;
    let lines = log.0.lock().unwrap().clone();
    assert!(lines.iter().any(|line| line.starts_with("storage recovered")), "{lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("stopped while storage is failed")), "{lines:?}");
}
