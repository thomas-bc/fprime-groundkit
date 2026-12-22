//! The storage that keeps one run in memory: the `storage-memory` plugin registers it, and the test
//! doubles of `testing` are built on it.

use crate::{async_trait, Error, KindSpec, Page, Query, Record, Result, RunInfo, Storage, StorageConfig, Timestamp};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

#[derive(Default)]
struct Memory {
    run: Option<RunInfo>,
    kinds: HashMap<String, KindSpec>,
    /// In `seq` order.
    records: Vec<Record>,
    dictionary: Vec<u8>,
    /// Oldest records are dropped beyond this many; 0 keeps all.
    max_records: usize,
    dropped: u64,
}

/// Storage that keeps one run in memory. The `storage-memory` plugin registers it.
#[derive(Default)]
pub struct MemoryStorage(Mutex<Memory>);

impl MemoryStorage {
    /// How many records were dropped to stay within `max-records`.
    pub fn dropped(&self) -> u64 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).dropped
    }

    /// Matching records in `seq` order, cut to the query's page size.
    fn page(&self, q: &Query, latest_only: bool) -> Result<Page> {
        let memory = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let run = memory.run.as_ref().ok_or_else(|| Error::storage("storage is not open"))?.run;
        // Records are in `seq` order: start at the first one the query can match.
        let start = memory.records.partition_point(|r| q.after_seq.is_some_and(|after| r.seq <= after));
        let limit = q.limit as usize;
        let matching = memory.records[start..].iter().filter(|r| q.matches(r, memory.kinds.get(&r.kind), run));
        let mut records: Vec<&Record> = if latest_only {
            // Later records replace earlier ones with the same key.
            let mut latest = BTreeMap::new();
            for record in matching {
                let entities = memory.kinds.get(&record.kind).is_some_and(|k| k.has_entities);
                let key = match entities {
                    true => (&record.kind, record.entity.clone(), None),
                    false => (&record.kind, None, record.id),
                };
                latest.insert(key, record);
            }
            let mut records: Vec<_> = latest.into_values().collect();
            records.sort_by_key(|r| r.seq);
            records
        } else {
            // One more than the page, to know whether there is a next page.
            matching.take(limit + 1).collect()
        };
        let more = records.len() > limit;
        records.truncate(limit);
        Ok(Page {
            next: records.last().filter(|_| more).map(|r| r.seq),
            records: records.into_iter().cloned().collect(),
        })
    }
}

#[async_trait]
impl Storage for MemoryStorage {
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        let run = RunInfo {
            run: 1,
            started: Timestamp::now(),
            gds_version: cfg.gds_version.clone(),
            dictionary_version: cfg.dictionary_version.clone(),
            plugins: cfg.plugins.clone(),
            first_seq: 1,
            reserved_seq: u64::MAX,
            dictionary_hash: cfg.dictionary_hash.clone(),
        };
        let mut memory = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if cfg.read_only {
            // No run begins: the last run, when this process has one.
            return memory.run.clone().ok_or_else(|| Error::storage("memory storage holds no run to open read-only"));
        }
        let max_records = cfg.options.parse_optional("max-records")?.unwrap_or(0);
        tracing::warn!("memory storage: records are lost when the GDS stops");
        *memory = Memory {
            max_records,
            dropped: 0,
            run: Some(run.clone()),
            kinds: cfg.kinds.iter().map(|k| (k.id.clone(), k.clone())).collect(),
            records: Vec::new(),
            dictionary: cfg.dictionary_json.clone(),
        };
        Ok(run)
    }

    async fn append(&self, batch: &[Record]) -> Result<()> {
        let mut memory = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for record in batch {
            // A record already stored is left as it is.
            if let Err(at) = memory.records.binary_search_by_key(&record.seq, |r| r.seq) {
                memory.records.insert(at, record.clone());
            }
        }
        let excess = memory.records.len().saturating_sub(memory.max_records);
        if memory.max_records > 0 && excess > 0 {
            if memory.dropped == 0 {
                tracing::warn!(max = memory.max_records, "memory storage is full: the oldest records are dropped");
            }
            memory.records.drain(..excess);
            memory.dropped += excess as u64;
        }
        Ok(())
    }

    async fn dictionary(&self, run: u32) -> Result<Option<Vec<u8>>> {
        let memory = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Ok(memory.run.as_ref().filter(|r| r.run == run).map(|_| memory.dictionary.clone()))
    }

    async fn query(&self, q: &Query) -> Result<Page> {
        self.page(q, false)
    }

    async fn latest(&self, q: &Query) -> Result<Page> {
        self.page(q, true)
    }

    async fn runs(&self) -> Result<Vec<RunInfo>> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).run.clone().into_iter().collect())
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}
