use crate::{
    Error, Filter, KindSpec, NewRecord, Page, Query, Record, Result, RunInfo, Status, Storage, Timestamp,
    KIND_STORAGE_GAP, KIND_STORAGE_RECOVERED,
};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, Notify};
use tokio::time::Instant;

/// Records waiting for storage. When this many wait, publishers (and so a TCP link) wait, for at
/// most the commit time-out: after it storage is failed and nothing waits.
const QUEUE: usize = 1_000;
/// Largest batch handed to storage in one append.
const BATCH: usize = 500;
/// Live records a subscriber may fall behind by before it lags (API-6).
const SUBSCRIBER_QUEUE: usize = 10_000;
/// Default and largest page of a history query (API-7).
pub(crate) const DEFAULT_LIMIT: u32 = 1_000;
pub(crate) const MAX_LIMIT: u32 = 10_000;
/// How often the size of the store and the room left are read for the status (STO-16).
const INFO_INTERVAL: Duration = Duration::from_secs(5);
/// How long a read of storage is waited for: beyond it the request is refused, not held (a file system that
/// takes no write holds a read of SQLite for as long as it lasts).
const READ_LIMIT: Duration = Duration::from_secs(10);
/// How many reads of storage run at once: those a stalled storage holds are no more than this.
const READS: usize = 16;
/// Sequence numbers reserved in storage ahead of use (STO-14). None can be reserved while storage has failed:
/// the half always left lasts 500 days at 10,000 records a second. A killed run uses up a whole block, and a
/// database has 2^63 numbers: enough for 9 million of them.
pub const RESERVE_BLOCK: u64 = 1_000_000_000_000;

/// Limits of the pipeline.
#[derive(Debug, Clone, Copy)]
pub struct PipelineOptions {
    /// A commit that takes longer puts storage in state `failed` (STO-9).
    pub commit_timeout: Duration,
    /// No record is accepted: the storage was opened read-only (STO-12).
    pub read_only: bool,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        PipelineOptions { commit_timeout: Duration::from_secs(2), read_only: false }
    }
}

struct State {
    next_seq: u64,
    /// The hand-off queue, in `seq` order, with the time each record was accepted.
    pending: VecDeque<(Instant, Record)>,
    /// The batch that was broadcast unstored while its commit has not ended: it is not yet in
    /// storage, or in a gap, so a subscriber that joins meanwhile is given it from here.
    unsettled: Vec<Record>,
    flushes: Vec<oneshot::Sender<()>>,
    /// Storage is failed: publishers do not wait and records are broadcast unstored.
    failed: bool,
    closed: bool,
    /// No commit task runs (stopped, or read-only): nothing is queued and nobody answers a flush.
    finished: bool,
}

struct Inner {
    storage: Arc<dyn Storage>,
    kinds: HashMap<String, KindSpec>,
    run: u32,
    options: PipelineOptions,
    state: Mutex<State>,
    /// Wakes the commit task.
    work: Notify,
    /// Wakes publishers waiting for room in the queue.
    space: Notify,
    live: broadcast::Sender<Arc<Record>>,
    /// Highest sequence number broadcast.
    cursor: AtomicU64,
    /// Highest sequence number reserved in storage.
    reserved: AtomicU64,
    status: Status,
    /// One permit for each read of storage that has not returned, answered or not.
    reads: Arc<tokio::sync::Semaphore>,
}

/// Await a call into the storage plugin; a panic there is an error like any other it returns (MNT-7).
async fn contained<T>(call: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let panicked = |message| Error::storage(format!("storage panicked: {message}"));
    crate::supervisor::caught(call).await.map_err(panicked)?
}

/// The record pipeline: number, store, then broadcast (docs/architecture.md, "The pipeline"). Cheap to clone.
#[derive(Clone)]
pub struct Records(Arc<Inner>);

impl Records {
    /// Start the pipeline on an opened storage, with the default limits.
    pub fn start(storage: Arc<dyn Storage>, run: &RunInfo, kinds: &[KindSpec], status: Status) -> Self {
        Self::start_with(storage, run, kinds, status, PipelineOptions::default())
    }

    pub fn start_with(
        storage: Arc<dyn Storage>,
        run: &RunInfo,
        kinds: &[KindSpec],
        status: Status,
        options: PipelineOptions,
    ) -> Self {
        let (live, _) = broadcast::channel(SUBSCRIBER_QUEUE);
        let records = Records(Arc::new(Inner {
            storage,
            kinds: kinds.iter().map(|k| (k.id.clone(), k.clone())).collect(),
            run: run.run,
            options,
            state: Mutex::new(State {
                next_seq: run.first_seq,
                pending: VecDeque::new(),
                unsettled: Vec::new(),
                flushes: Vec::new(),
                failed: false,
                closed: options.read_only,
                finished: options.read_only,
            }),
            work: Notify::new(),
            space: Notify::new(),
            live,
            cursor: AtomicU64::new(run.first_seq.saturating_sub(1)),
            reserved: AtomicU64::new(run.reserved_seq),
            status,
            reads: Arc::new(tokio::sync::Semaphore::new(READS)),
        }));
        records.0.status.set_storage(if options.read_only { "read-only" } else { "ok" });
        if !options.read_only {
            tokio::spawn(records.clone().commit_loop());
        }
        records
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock only means a panic elsewhere; the data is still usable.
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Up to `max` records from the head of the queue, with the time the first was accepted. With
    /// nothing queued, whoever waits for a flush is told; `None` when the pipeline has stopped.
    fn take(&self, max: usize) -> Option<(Vec<Record>, Option<Instant>)> {
        let mut state = self.state();
        let accepted = state.pending.front().map(|(accepted, _)| *accepted);
        let n = state.pending.len().min(max);
        let batch: Vec<Record> = state.pending.drain(..n).map(|(_, record)| record).collect();
        if batch.is_empty() {
            for done in state.flushes.drain(..) {
                let _ = done.send(());
            }
            if state.closed {
                state.finished = true;
                return None;
            }
        }
        Some((batch, accepted))
    }

    /// Store each batch, then broadcast it: a record is never live before it is stored, unless
    /// storage is failed (STO-9). A record waits for storage at most the commit time-out from the
    /// moment it was accepted, so a slow storage is a failed one, not a slower GDS.
    ///
    /// A commit is awaited to its end, also past the time-out: whether its batch is lost is what
    /// storage answers, never the time-out alone. While storage is failed, one batch at a time is
    /// still offered to it, which is the retry, and nothing queues behind that batch: it and every
    /// record queued are broadcast with `stored = false`. What storage did not take is counted in
    /// the status and reported as a gap when storage accepts a batch again. When it never does, there is
    /// no storage to hold a gap: the log names what was lost when the pipeline stops.
    async fn commit_loop(self) {
        // First and last sequence number not stored.
        let mut gap: Option<(u64, u64)> = None;
        // How many records of the gap.
        let mut lost = 0;
        let mut failed = false;
        let mut info_read = Instant::now();
        loop {
            let Some((batch, accepted)) = self.take(BATCH) else { return Self::stopped_failed(gap, lost) };
            let Some(accepted) = accepted else {
                self.0.work.notified().await;
                continue;
            };
            self.0.space.notify_waiters();
            let to_store: Vec<Record> = batch.iter().filter(|r| !self.transient(r)).cloned().collect();
            let limit = self.0.options.commit_timeout;
            let append = contained(self.0.storage.append(&to_store));
            tokio::pin!(append);
            // The records to broadcast when the commit ends; `None` once they were broadcast unstored.
            let mut waiting = Some(batch);
            let result = loop {
                tokio::select! {
                    biased;
                    result = &mut append => break result,
                    _ = tokio::time::sleep_until(accepted + limit), if waiting.is_some() => {
                        let late = Error::storage(format!("commit did not finish in {} ms", limit.as_millis()));
                        self.fail(&mut failed, &late);
                    }
                    _ = self.0.work.notified(), if failed => {}
                }
                // Live now; whether the batch is lost is known when the commit ends.
                if waiting.is_some() {
                    self.state().unsettled = to_store.iter().map(|r| Record { stored: false, ..r.clone() }).collect();
                }
                self.broadcast(waiting.take().unwrap_or_default(), false);
                match self.take(usize::MAX) {
                    Some((more, _)) => {
                        lost += self.lost(&mut gap, &more);
                        self.broadcast(more, false);
                    }
                    // Stopped while storage holds a commit: it is not waited for.
                    None => return Self::stopped_failed(gap, lost),
                }
            };
            self.state().unsettled.clear();
            match result {
                Ok(()) => {
                    self.broadcast(waiting.unwrap_or_default(), true);
                    // A batch of transient records only wrote nothing: it says nothing of storage.
                    if !to_store.is_empty() && std::mem::take(&mut failed) {
                        self.recovered(gap.take());
                        lost = 0;
                    }
                    self.reserve_ahead().await;
                    if info_read.elapsed() >= INFO_INTERVAL {
                        info_read = Instant::now();
                        self.report_storage_info().await;
                    }
                }
                Err(e) => {
                    self.fail(&mut failed, &e);
                    lost += self.lost(&mut gap, &to_store);
                    self.broadcast(waiting.unwrap_or_default(), false);
                }
            }
        }
    }

    fn transient(&self, record: &Record) -> bool {
        self.0.kinds.get(&record.kind).is_some_and(|k| k.transient)
    }

    /// Storage is failed: say so, and let publishers through (STO-9).
    fn fail(&self, failed: &mut bool, error: &Error) {
        if !std::mem::replace(failed, true) {
            tracing::error!(error = %error, "storage failed: records are delivered unstored");
            // Kept among the warnings after storage takes records again: records of this run were lost.
            self.0.status.warn(&format!("storage failed, records since are not stored: {error}"));
        }
        self.0.status.set_storage(&format!("failed: {error}"));
        self.state().failed = true;
        // Publishers no longer wait for room.
        self.0.space.notify_waiters();
    }

    /// Count records that storage did not take in the gap and the status (STO-9); how many they are.
    fn lost(&self, gap: &mut Option<(u64, u64)>, batch: &[Record]) -> u64 {
        let lost: Vec<u64> = batch.iter().filter(|r| !self.transient(r)).map(|r| r.seq).collect();
        if let Some((first, last)) = lost.first().zip(lost.last()) {
            // A gap record that is lost itself: the next one names what it named as well.
            let named = batch.iter().filter(|r| r.kind == KIND_STORAGE_GAP);
            let named = named.filter_map(|r| r.body["first_seq"].as_str()?.parse::<u64>().ok()).min();
            let first = named.map_or(*first, |n| n.min(*first));
            *gap = Some((gap.map_or(first, |g| g.0.min(first)), gap.map_or(*last, |g| g.1.max(*last))));
            self.0.status.add_unstored(lost.len() as u64, *gap);
        }
        lost.len() as u64
    }

    /// The pipeline stops while storage is failed: no gap record is stored, so the log is the one place
    /// that names what the database of this run does not hold.
    fn stopped_failed(gap: Option<(u64, u64)>, lost: u64) {
        if let Some((first, last)) = gap {
            tracing::error!(
                first_seq = first,
                last_seq = last,
                records = lost,
                "stopped while storage is failed; these records were not stored and the database holds no gap for them"
            );
        }
    }

    /// Storage accepts records again: say so, and say what was not stored (STO-9).
    fn recovered(&self, gap: Option<(u64, u64)>) {
        self.state().failed = false;
        self.0.status.set_storage("ok");
        if let Some((first, last)) = gap {
            tracing::error!(first_seq = first, last_seq = last, "storage recovered; these records were not stored");
            let lost = json!({"first_seq": first.to_string(), "last_seq": last.to_string()});
            let _ = self.enqueue(NewRecord::new(KIND_STORAGE_GAP, lost));
        }
        let _ = self.enqueue(NewRecord::new(KIND_STORAGE_RECOVERED, json!({})));
    }

    /// Put the size of the store and the room left in the status, with a warning when little is left.
    pub(crate) async fn report_storage_info(&self) {
        let info = tokio::time::timeout(self.0.options.commit_timeout, contained(self.0.storage.info())).await;
        let Ok(Ok(info)) = info else { return };
        if info.is_some_and(|i| i.low_space) {
            self.0.status.warn("little disk space is left for the database");
        }
        self.0.status.set_storage_info(info);
    }

    /// Keep the reservation in storage ahead of the numbers handed out (STO-14).
    async fn reserve_ahead(&self) {
        let next = self.state().next_seq;
        if next + RESERVE_BLOCK / 2 <= self.0.reserved.load(Ordering::SeqCst) {
            return;
        }
        let through = next + RESERVE_BLOCK;
        match tokio::time::timeout(self.0.options.commit_timeout, contained(self.0.storage.reserve(through))).await {
            Ok(Ok(())) => self.0.reserved.store(through, Ordering::SeqCst),
            Ok(Err(e)) => tracing::warn!(error = %e, "sequence numbers could not be reserved"),
            Err(_) => tracing::warn!("sequence numbers could not be reserved: time-out"),
        }
    }

    /// `committed`: storage took the batch. `stored` is false only for a record that storage lost;
    /// a record of a transient kind, which storage is never given, is not one.
    fn broadcast(&self, batch: Vec<Record>, committed: bool) {
        self.0.status.count("records", batch.len() as u64);
        for mut record in batch {
            // Every record numbered, whoever published it: the link, the uplink service, a plugin.
            self.0.status.count(&format!("kind.{}", record.kind), 1);
            record.stored = committed || self.transient(&record);
            self.0.cursor.fetch_max(record.seq, Ordering::SeqCst);
            // An error only means there is no subscriber.
            let _ = self.0.live.send(Arc::new(record));
        }
    }

    /// Publish a record. Returns its sequence number, assigned now; storage follows.
    /// Waits while the hand-off queue is full and storage is not failed, which makes a TCP link
    /// wait (docs/architecture.md, "The pipeline").
    pub async fn publish(&self, new: NewRecord) -> Result<u64> {
        loop {
            let space = self.0.space.notified();
            tokio::pin!(space);
            // Registered before the check, so a wake-up between check and wait is not lost.
            space.as_mut().enable();
            let full = {
                let state = self.state();
                !state.failed && !state.closed && state.pending.len() >= QUEUE
            };
            if !full {
                return self.enqueue(new);
            }
            space.await;
        }
    }

    /// The storage was opened read-only (`--replay`, `--read-only`): no record is accepted and no link runs.
    pub fn read_only(&self) -> bool {
        self.0.options.read_only
    }

    /// Publish a record of the uplink service: it never waits for room in the queue, so
    /// commanding does not wait behind telemetry (LNK-11).
    pub fn publish_uplink(&self, new: NewRecord) -> Result<u64> {
        self.enqueue(new)
    }

    fn enqueue(&self, new: NewRecord) -> Result<u64> {
        if !self.0.kinds.contains_key(&new.kind) {
            return Err(Error::Invalid(format!("record kind \"{}\" is not registered", new.kind)));
        }
        let seq = {
            let mut state = self.state();
            if state.closed {
                let why = if self.0.options.read_only { "the storage is read-only" } else { "pipeline stopped" };
                return Err(Error::storage(why));
            }
            let seq = state.next_seq;
            state.next_seq += 1;
            let record = Record {
                seq,
                run: self.0.run,
                ground_time: Timestamp::now(),
                kind: new.kind,
                flight_time: new.flight_time,
                id: new.id,
                entity: new.entity,
                stored: true,
                raw: new.raw,
                meta: new.meta,
                body: new.body,
            };
            state.pending.push_back((Instant::now(), record));
            seq
        };
        self.0.work.notify_one();
        if seq == self.0.reserved.load(Ordering::SeqCst).saturating_add(1) {
            tracing::warn!(seq, "sequence numbers are used beyond the reservation in storage");
            self.0.status.warn("sequence numbers are used beyond the reservation in storage");
        }
        Ok(seq)
    }

    /// Wait until every record published so far is broadcast (and stored, unless storage is failed).
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        {
            let mut state = self.state();
            if state.finished {
                return;
            }
            state.flushes.push(done);
        }
        self.0.work.notify_one();
        let _ = wait.await;
    }

    /// Stop accepting records, flush, and give back the unused reservation so the next
    /// run continues at the next number.
    pub async fn stop(&self) {
        let (next, failed) = {
            let mut state = self.state();
            if state.closed {
                return;
            }
            state.closed = true;
            (state.next_seq, state.failed)
        };
        self.flush().await;
        if !failed {
            let release = contained(self.0.storage.reserve(next - 1));
            let released = tokio::time::timeout(self.0.options.commit_timeout, release);
            if !matches!(released.await, Ok(Ok(()))) {
                tracing::warn!("the sequence number reservation was not released");
            }
        }
    }

    /// Records matching `filter`: those stored after `from_seq` first, then live ones,
    /// none repeated and none missing (API-5). `None` starts with the next live record.
    /// A starting point beyond the last number given to a record (one read from another database) is
    /// taken as that number: no record is skipped until the numbers reach it.
    pub fn subscribe(&self, filter: Filter, from_seq: Option<u64>) -> RecordStream {
        // Before the receiver: a record broadcast in between is read live, not passed over after a lag.
        let cursor = self.cursor();
        let live = self.0.live.subscribe();
        // The cursor, of a read-only pipeline, which numbers nothing.
        let given = self.state().next_seq.saturating_sub(1).max(self.cursor());
        let from_seq = from_seq.map(|seq| seq.min(given));
        // After the receiver: a batch broadcast unstored from here on is read live.
        let unsettled = from_seq.map(|_| self.state().unsettled.clone()).unwrap_or_default();
        RecordStream {
            live,
            records: self.clone(),
            filter,
            last: from_seq.unwrap_or(0),
            from: from_seq.unwrap_or(cursor),
            unsettled,
            replaying: from_seq.is_some(),
            caught_up: from_seq.is_none(),
            replay: VecDeque::new(),
        }
    }

    fn checked(&self, mut q: Query) -> Result<Query> {
        if q.limit == 0 {
            q.limit = DEFAULT_LIMIT;
        }
        q.limit = q.limit.min(MAX_LIMIT);
        let kinds: Vec<KindSpec> = self.0.kinds.values().cloned().collect();
        q.validate(&kinds)?;
        Ok(q)
    }

    /// Whether `q` is one this GDS answers (its kinds exist), without reading storage.
    pub fn check(&self, q: Query) -> Result<()> {
        self.checked(q).map(|_| ())
    }

    /// A read of storage, waited for `READ_LIMIT` at most. A read that is not answered goes on in a task
    /// of its own and keeps its permit until storage returns, so a storage that stalls holds `READS` reads
    /// and no more: the next ones are refused after the same wait, without one more thread held.
    async fn read<T, F>(&self, read: impl FnOnce(Arc<dyn Storage>) -> F) -> Result<T>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        let late = || Error::storage(format!("storage did not answer the read in {} s", READ_LIMIT.as_secs()));
        let read = read(self.0.storage.clone());
        let reads = self.0.reads.clone();
        let answer = async move {
            let permit = reads.acquire_owned().await.map_err(|_| late())?;
            let task = tokio::spawn(async move {
                let _permit = permit;
                read.await
            });
            task.await.unwrap_or_else(|e| Err(Error::storage(format!("storage panicked: {e}"))))
        };
        tokio::time::timeout(READ_LIMIT, answer).await.unwrap_or_else(|_| Err(late()))
    }

    /// One page of history. A `limit` of 0 means the default page size.
    pub async fn query(&self, q: Query) -> Result<Page> {
        let q = self.checked(q)?;
        self.read(|storage| async move { storage.query(&q).await }).await
    }

    /// Current state: the latest matching record per entity or identifier.
    pub async fn latest(&self, q: Query) -> Result<Page> {
        let q = self.checked(q)?;
        self.read(|storage| async move { storage.latest(&q).await }).await
    }

    /// Put the cursor of a read-only pipeline on the last record stored of its run, which nothing
    /// broadcast: what a client reads up to the cursor is then the whole run. The storage has no query
    /// for the last record, so it is found by halving between the first number of the run and the
    /// highest one reserved.
    pub async fn seek_stored_end(&self, run: &RunInfo) -> Result<()> {
        let (mut last, mut high) = (run.first_seq.saturating_sub(1), run.reserved_seq);
        while last < high {
            let middle = last + (high - last).div_ceil(2);
            let page = self.query(Query { after_seq: Some(middle - 1), limit: 1, ..Default::default() }).await?;
            match page.records.first() {
                Some(record) => last = record.seq,
                None => high = middle - 1,
            }
        }
        self.0.cursor.store(last, Ordering::SeqCst);
        Ok(())
    }

    /// How many records were accepted and are not yet given to storage.
    pub fn unwritten(&self) -> usize {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).pending.len()
    }

    /// Highest sequence number broadcast so far; of a read-only pipeline, the last one stored of its run.
    pub fn cursor(&self) -> u64 {
        self.0.cursor.load(Ordering::SeqCst)
    }

    pub fn kinds(&self) -> Vec<KindSpec> {
        let mut kinds: Vec<_> = self.0.kinds.values().cloned().collect();
        kinds.sort_by(|a, b| a.id.cmp(&b.id));
        kinds
    }

    pub async fn runs(&self) -> Result<Vec<RunInfo>> {
        self.read(|storage| async move { storage.runs().await }).await
    }

    /// The dictionary JSON of a run, when the storage keeps it (STO-4).
    pub async fn dictionary(&self, run: u32) -> Result<Option<Vec<u8>>> {
        self.read(|storage| async move { storage.dictionary(run).await }).await
    }
}

/// Why a strict stream ended.
#[derive(Debug, PartialEq, Eq)]
pub enum StreamEnd {
    Closed,
    /// The subscriber was too slow; `last_seq` is the last record it received.
    Lagged {
        last_seq: u64,
    },
}

/// What a subscription delivers.
#[derive(Debug)]
pub enum StreamItem {
    Record(Box<Record>),
    /// The replay has ended: every later record is live. `seq` is the last record delivered.
    Live {
        seq: u64,
    },
}

/// A subscription: replay from storage, then live records.
pub struct RecordStream {
    records: Records,
    filter: Filter,
    live: broadcast::Receiver<Arc<Record>>,
    /// Sequence number of the last record seen; nothing at or below it is delivered again.
    last: u64,
    /// Where the subscription started: a gap record about earlier records is not for it, and a
    /// stream that lagged resumes from storage no earlier.
    from: u64,
    replaying: bool,
    /// The batch that had been broadcast unstored when the subscription started, its commit not ended:
    /// given after the replay, unless the replay read it from storage.
    unsettled: Vec<Record>,
    /// The replay ended since `take_caught_up` was last called.
    caught_up: bool,
    replay: VecDeque<Record>,
}

impl RecordStream {
    /// The next record, or `Live` once when the replay from storage has ended (at once
    /// for a subscription without a starting point). A subscriber that lagged is reported.
    pub async fn next_item(&mut self) -> Result<StreamItem, StreamEnd> {
        loop {
            if let Some(record) = self.replay.pop_front() {
                self.last = self.last.max(record.seq);
                return Ok(StreamItem::Record(Box::new(record)));
            }
            if std::mem::take(&mut self.caught_up) {
                return Ok(StreamItem::Live { seq: self.last });
            }
            if self.replaying {
                // The live receiver exists already, so a record committed while this
                // query runs is seen there and dropped below if the query returned it too.
                let mut kinds = self.filter.kinds.clone();
                if !kinds.is_empty() && !kinds.iter().any(|k| k == KIND_STORAGE_GAP) {
                    // A replay that crosses a gap is told what it missed (STO-9).
                    kinds.push(KIND_STORAGE_GAP.to_string());
                }
                // Every run: a client continues across a restart of the GDS (API-5).
                let query = Query { kinds, after_seq: Some(self.last), all_runs: true, ..Default::default() };
                match self.records.query(query).await {
                    Ok(page) => {
                        // Nothing may have passed the filter, and a storage may stop reading before
                        // it found a record (`Page::next`): continue after what this page covers.
                        let end = page.records.last().map(|r| r.seq).max(page.next);
                        let (filter, from) = (&self.filter, self.from);
                        self.replay.extend(page.records.into_iter().filter(|r| filter.matches(r) || covers(r, from)));
                        match end.filter(|end| *end > self.last) {
                            Some(end) => self.last = end,
                            None => {
                                let (last, unsettled) = (self.last, std::mem::take(&mut self.unsettled));
                                self.replay.extend(unsettled.into_iter().filter(|r| r.seq > last && filter.matches(r)));
                                self.replaying = false;
                                self.caught_up = true;
                            }
                        }
                    }
                    Err(_) => return Err(StreamEnd::Closed),
                }
                continue;
            }
            match self.live.recv().await {
                // A gap is for a stream of other kinds too, as in the replay (STO-9).
                Ok(record)
                    if record.seq > self.last && (self.filter.matches(&record) || covers(&record, self.from)) =>
                {
                    self.last = record.seq;
                    return Ok(StreamItem::Record(Box::new((*record).clone())));
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => return Err(StreamEnd::Lagged { last_seq: self.last }),
                Err(broadcast::error::RecvError::Closed) => return Err(StreamEnd::Closed),
            }
        }
    }

    /// The next record; a subscriber that lagged is reported instead of resumed (API-6).
    pub async fn next_strict(&mut self) -> Result<Record, StreamEnd> {
        loop {
            if let StreamItem::Record(record) = self.next_item().await? {
                return Ok(*record);
            }
        }
    }

    /// The next record; a subscriber that lagged resumes from storage at its last record. What is not
    /// in storage (a transient kind, a record delivered while storage was failed) cannot be read again:
    /// the lag is logged, counted (`subscriber_lagged`) and a warning of the status.
    pub async fn next(&mut self) -> Option<Record> {
        loop {
            match self.next_strict().await {
                // A handler gets its own kinds only; a gap is in the status and the log.
                Ok(record) if !self.filter.matches(&record) => {}
                Ok(record) => return Some(record),
                Err(StreamEnd::Closed) => return None,
                Err(StreamEnd::Lagged { last_seq }) => {
                    let kinds = self.filter.kinds.join(", ");
                    tracing::warn!(
                        last_seq,
                        kinds,
                        "a handler fell behind: records that are not stored are lost to it"
                    );
                    let status = &self.records.0.status;
                    status.count("subscriber_lagged", 1);
                    status.warn(&format!(
                        "a handler of {kinds} fell behind the records: those that are not stored were lost to it"
                    ));
                    self.live = self.live.resubscribe();
                    self.last = self.last.max(self.from);
                    self.replaying = true;
                }
            }
        }
    }
}

/// True for a gap record about records after `from`.
fn covers(record: &Record, from: u64) -> bool {
    let last = record.body["last_seq"].as_str().and_then(|s| s.parse::<u64>().ok());
    record.kind == KIND_STORAGE_GAP && last.is_some_and(|last| last > from)
}
