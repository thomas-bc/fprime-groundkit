//! The replay of a subscription on a storage that stops reading before the end (`Page::next`).

use groundkit_core::*;
use serde_json::json;
use std::sync::Arc;

/// Reads two records for a page, whatever the query: a page may be short or empty and still not the last.
#[derive(Default)]
struct ShortScan(MemoryStorage);

#[async_trait]
impl Storage for ShortScan {
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        self.0.open(cfg).await
    }
    async fn append(&self, batch: &[Record]) -> Result<()> {
        self.0.append(batch).await
    }
    async fn query(&self, q: &Query) -> Result<Page> {
        let scan = Query { kinds: Vec::new(), limit: 2, ..q.clone() };
        let scanned = self.0.query(&scan).await?;
        let next = scanned.next;
        let records = scanned.records.into_iter().filter(|r| q.kinds.is_empty() || q.kinds.contains(&r.kind)).collect();
        Ok(Page { records, next })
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
async fn a_replay_continues_past_an_empty_page_that_is_not_the_last() {
    let mut kinds = Registry::new().kinds.clone();
    kinds.extend([KindSpec::new("t.many", ""), KindSpec::new("t.rare", "")]);
    let storage = Arc::new(ShortScan::default());
    let run = storage.open(&StorageConfig { kinds: kinds.clone(), ..Default::default() }).await.unwrap();
    let records = Records::start(storage, &run, &kinds, Status::default());
    for n in 0..7 {
        records.publish(NewRecord::new("t.many", json!({"n": n}))).await.unwrap();
    }
    let rare = records.publish(NewRecord::new("t.rare", json!({}))).await.unwrap();
    records.flush().await;

    // Three pages hold nothing of the kind asked for; the record is after them.
    let mut replay = records.subscribe(Filter::kinds(&["t.rare"]), Some(0));
    match replay.next_item().await.unwrap() {
        StreamItem::Record(record) => assert_eq!(record.seq, rare),
        StreamItem::Live { seq } => panic!("the replay ended at {seq}, before record {rare}"),
    }
    assert!(matches!(replay.next_item().await.unwrap(), StreamItem::Live { seq } if seq == rare));
}
