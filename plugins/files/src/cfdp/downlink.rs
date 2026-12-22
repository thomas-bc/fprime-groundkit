//! CFDP class 1 downlink (FIL-2, FIL-3): the ground is the receiving entity.
//!
//! A transfer is known by the entity that sends it and its sequence number, and several may be in
//! progress. File data is written where its offset says, in any order; the Metadata PDU may come late or
//! not at all. Class 1 has no retransmission: the file is finished when an EOF PDU has come and the
//! checksum of what was received is the one it gives, and has failed when no PDU has come for `timeout`.

use super::pdu::{Header, Pdu, CANCELED};
use super::Received;
use crate::downlink::{close, set, write_at};
use crate::packet::Checksum;
use crate::{
    downlink_name, publish, Options, Shared, State, Transfer, TransferState, KIND_DOWNLINK, KIND_PACKET, KIND_PROBLEM,
    PARTIAL,
};
use groundkit_core::serde_json::{self, json};
use groundkit_core::{async_trait, Context, Filter, Handler, NewRecord, Record, RecordStream, Result};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::File;
use tokio::time::Instant;

/// Transfers in progress, at most: each has a partial file. `CfdpManager` sends one file at a time on a
/// channel.
const MAX_ACTIVE: usize = 16;
/// Ended transfers remembered, so that a PDU that comes after the end does not start one again: four times
/// the transfers that can be in progress, and a search of that many numbers for a PDU of no transfer.
const REMEMBERED: usize = 64;
/// How long a Metadata PDU of an ended transfer is taken for a late or repeated one. Reordering on a link
/// delays a PDU by less; flight software that restarted, and counts from 1 again, sends its first file later.
const LATE: Duration = Duration::from_secs(2);

/// Source entity and transaction sequence number.
type Key = (u64, u64);

struct Active {
    transfer: Transfer,
    /// `None`: the transfer has failed; its PDUs are discarded until they stop.
    file: Option<File>,
    /// `<downlink>/<PARTIAL>/<id of the transfer>`: no name of the flight side is used before the end.
    part: std::path::PathBuf,
    /// The checksum of the bytes in the file, kept as they are written.
    checksum: Checksum,
    /// The Metadata PDU has come: name and size are known.
    metadata: bool,
    /// Checksum and size of the EOF PDU, once it has come.
    eof: Option<(u32, u64)>,
    last_pdu: Instant,
}

pub(crate) struct DownlinkHandler {
    shared: Arc<Shared>,
    options: Options,
    ground: u64,
    active: HashMap<Key, Active>,
    ended: Ended,
}

/// The transfers that ended, the oldest first, each with the time of its end.
#[derive(Default)]
struct Ended(VecDeque<(Key, Instant)>);

impl Ended {
    fn push(&mut self, key: Key, now: Instant) {
        self.0.retain(|(ended, _)| *ended != key);
        self.0.push_back((key, now));
        if self.0.len() > REMEMBERED {
            self.0.pop_front();
        }
    }

    /// Whether a PDU of `key` that comes at `now` belongs to a transfer that ended. A Metadata PDU does
    /// for `LATE` only: after that it starts a transfer, as `CfdpManager` counts from 1 again each time
    /// the flight software starts.
    fn holds(&self, key: Key, metadata: bool, now: Instant) -> bool {
        self.0.iter().any(|(ended, at)| *ended == key && !(metadata && now.duration_since(*at) >= LATE))
    }
}

#[async_trait]
impl Handler for DownlinkHandler {
    fn subscription(&self) -> Filter {
        Filter::kinds(&[KIND_PACKET])
    }

    async fn run(mut self: Box<Self>, ctx: Context, mut records: RecordStream) -> Result<()> {
        self.options.in_run(&ctx);
        let mut shutdown = ctx.shutdown.clone();
        loop {
            let next = self.active.iter().map(|(key, active)| (active.last_pdu + self.options.timeout, *key)).min();
            let timed_out = async {
                match next {
                    Some((at, key)) => {
                        tokio::time::sleep_until(at).await;
                        key
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = shutdown.cancelled() => {
                    for key in self.active.keys().copied().collect::<Vec<_>>() {
                        self.end(&ctx, key, TransferState::Failed, Some("the GDS stopped".into())).await;
                    }
                    return Ok(());
                }
                key = timed_out => self.timed_out(&ctx, key).await,
                record = records.next() => match record {
                    Some(record) => self.pdu(&ctx, &record).await,
                    None => return Ok(()),
                },
            }
        }
    }
}

impl DownlinkHandler {
    pub fn new(shared: Arc<Shared>, options: Options, ground: u32) -> Self {
        DownlinkHandler { shared, options, ground: u64::from(ground), active: HashMap::new(), ended: Ended::default() }
    }

    async fn pdu(&mut self, ctx: &Context, record: &Record) {
        // The decoder wrote the body: the bytes of the link are not read again here.
        let Ok(Received { header, pdu }) = serde_json::from_value(record.body.clone()) else { return };
        let key = (header.source_entity, header.transaction);
        if header.destination_entity != self.ground {
            let reason = format!(
                "CFDP PDU for entity {}; this ground is entity {} (option cfdp-ground-entity)",
                header.destination_entity, self.ground
            );
            return self.problem(ctx, key, reason).await;
        }
        if let Pdu::Other { directive } = &pdu {
            return self.problem(ctx, key, format!("{directive} PDU ignored: only class 1 is supported")).await;
        }
        if !self.active.contains_key(&key) {
            if self.ended.holds(key, matches!(pdu, Pdu::Metadata { .. }), Instant::now()) {
                return self.problem(ctx, key, "CFDP PDU of a transfer that has ended".into()).await;
            }
            if self.active.len() >= MAX_ACTIVE {
                let reason = format!("CFDP PDU of a new transfer while {MAX_ACTIVE} are in progress; ignored");
                return self.problem(ctx, key, reason).await;
            }
            self.start(ctx, key, &header).await;
        }
        let Some(active) = self.active.get_mut(&key) else { return };
        active.last_pdu = Instant::now();
        if active.file.is_none() {
            if matches!(pdu, Pdu::Eof { .. }) {
                self.forget(key);
            }
            return;
        }
        match pdu {
            Pdu::Metadata { size, source, destination, modular_checksum } => {
                if active.metadata {
                    return self.problem(ctx, key, "a second Metadata PDU; ignored".into()).await;
                }
                active.metadata = true;
                (active.transfer.source, active.transfer.destination, active.transfer.size) =
                    (source, destination, size);
                // One path component (FIL-3): the file is kept under this name in the downlink directory.
                let refused = match downlink_name(&active.transfer.destination) {
                    Err(reason) => Some(reason),
                    Ok(name) => {
                        active.transfer.name = name;
                        if !modular_checksum {
                            Some("the checksum is not the modular one of CFDP".into())
                        } else if active.transfer.done > size {
                            let done = active.transfer.done;
                            Some(format!(
                                "file data up to byte {done} was received, the Metadata PDU says {size} bytes"
                            ))
                        } else {
                            None
                        }
                    }
                };
                // The EOF PDU came first and gave another size: the end it would have been, had it come last.
                let eof = active.eof.filter(|(_, eof)| refused.is_none() && *eof != size);
                if let Some((_, eof)) = eof {
                    let reason = format!("the EOF PDU says {eof} bytes, the Metadata PDU {size}");
                    return self.end(ctx, key, TransferState::Failed, Some(reason)).await;
                }
                match refused {
                    Some(reason) => return self.fail(ctx, key, reason).await,
                    None => {
                        set(&self.shared, &active.transfer);
                        publish(ctx, active.transfer.record(KIND_DOWNLINK)).await;
                    }
                }
            }
            Pdu::FileData { offset, length } => {
                let data = &record.raw[record.raw.len().saturating_sub(length)..];
                let (file, end) = (active.file.as_mut().expect("checked above"), offset + data.len() as u64);
                let problem = if active.metadata && end > active.transfer.size {
                    Some(format!(
                        "data at offset {offset} ends after the file size {}; not written",
                        active.transfer.size
                    ))
                } else if let Err(e) = write_at(file, offset, data, active.transfer.done, &mut active.checksum).await {
                    Some(format!("write failed: {e}"))
                } else {
                    active.transfer.done = active.transfer.done.max(end);
                    None
                };
                if let Some(reason) = problem {
                    return self.problem(ctx, key, reason).await;
                }
                let percent = |done: u64| done * 100 / active.transfer.size.max(1);
                let before = set(&self.shared, &active.transfer);
                // One record per percent, not one per PDU; none while the size is not known.
                if active.metadata && percent(before) != percent(active.transfer.done) {
                    publish(ctx, active.transfer.record(KIND_DOWNLINK)).await;
                }
            }
            Pdu::Eof { condition, checksum, size } => {
                if condition == CANCELED {
                    return self.end(ctx, key, TransferState::Canceled, None).await;
                } else if condition != 0 {
                    let reason = format!("the flight software ended the transfer: CFDP condition code {condition}");
                    return self.end(ctx, key, TransferState::Failed, Some(reason)).await;
                } else if active.metadata && size != active.transfer.size {
                    let reason = format!("the EOF PDU says {size} bytes, the Metadata PDU {}", active.transfer.size);
                    return self.end(ctx, key, TransferState::Failed, Some(reason)).await;
                }
                active.eof = Some((checksum, size));
            }
            Pdu::Other { .. } => {}
        }
        self.finish(ctx, key).await;
    }

    /// The first PDU of a transfer, whichever it is: its partial file is created.
    async fn start(&mut self, ctx: &Context, key: Key, header: &Header) {
        let mut transfer = Transfer {
            started: Transfer::now(),
            ..Transfer::new(self.shared.new_id("down"), TransferState::Transferring)
        };
        let part = self.options.downlink_dir().map(|directory| directory.join(PARTIAL).join(&transfer.id));
        let created = match (&part, header.acknowledged) {
            (_, true) => Err("a class 2 (acknowledged) transfer: only class 1 is supported".to_string()),
            (Ok(part), _) => crate::create_new(part).await.map_err(|e| e.to_string()),
            (Err(reason), _) => Err(reason.clone()),
        };
        let file = match created {
            Ok(file) => Some(file),
            Err(reason) => {
                (transfer.state, transfer.reason) = (TransferState::Failed, Some(reason));
                transfer.ended = Transfer::now();
                None
            }
        };
        {
            let mut state = self.shared.state();
            state.downlinks.push(transfer.clone());
            State::trim(&mut state.downlinks);
        }
        publish(ctx, transfer.record(KIND_DOWNLINK)).await;
        let active = Active {
            transfer,
            file,
            part: part.unwrap_or_default(),
            checksum: Checksum::default(),
            metadata: false,
            eof: None,
            last_pdu: Instant::now(),
        };
        self.active.insert(key, active);
    }

    /// After a PDU: the file is finished once the EOF PDU has come and the checksum agrees. Until then
    /// file data that was overtaken by the EOF PDU may still come.
    async fn finish(&mut self, ctx: &Context, key: Key) {
        let Some(active) = self.active.get_mut(&key) else { return };
        let (Some((checksum, size)), Some(file)) = (active.eof, &active.file) else { return };
        if active.transfer.done > size {
            let reason =
                format!("file data up to byte {} was received, the EOF PDU says {size} bytes", active.transfer.done);
            return self.end(ctx, key, TransferState::Failed, Some(reason)).await;
        }
        if active.checksum.0 != checksum {
            return;
        }
        // Bytes that never came and add nothing to the checksum are zeros: the file has the size announced.
        if let Err(e) = file.set_len(size).await {
            return self
                .end(ctx, key, TransferState::Failed, Some(format!("the file could not be written: {e}")))
                .await;
        }
        (active.transfer.size, active.transfer.done) = (size, size);
        if !active.metadata {
            active.transfer.name = format!("cfdp-{}-{}", key.0, key.1);
            let reason = format!("no Metadata PDU was received: the file is kept as {}", active.transfer.name);
            self.problem(ctx, key, reason).await;
        }
        self.end(ctx, key, TransferState::Finished, None).await;
    }

    async fn timed_out(&mut self, ctx: &Context, key: Key) {
        let Some(active) = self.active.get(&key) else { return };
        let waited = self.options.timeout.as_secs_f64();
        let reason = match active.eof {
            Some((checksum, _)) => format!(
                "checksum is {:#010x}, the EOF PDU says {checksum:#010x}, and no data for {waited} s: file data was lost",
                active.checksum.0
            ),
            None => format!("no data for {waited} s and no EOF PDU"),
        };
        self.end(ctx, key, TransferState::Failed, Some(reason)).await;
    }

    /// The transfer has failed; what else comes of it is discarded.
    async fn fail(&mut self, ctx: &Context, key: Key, reason: String) {
        let Some(active) = self.active.get_mut(&key) else { return };
        if let Some(file) = active.file.take() {
            close(&self.shared, ctx, &mut active.transfer, file, &active.part, TransferState::Failed, Some(reason))
                .await;
        }
    }

    async fn end(&mut self, ctx: &Context, key: Key, state: TransferState, reason: Option<String>) {
        let Some(mut active) = self.forget(key) else { return };
        if let Some(file) = active.file.take() {
            close(&self.shared, ctx, &mut active.transfer, file, &active.part, state, reason).await;
        }
    }

    fn forget(&mut self, key: Key) -> Option<Active> {
        self.ended.push(key, Instant::now());
        self.active.remove(&key)
    }

    async fn problem(&mut self, ctx: &Context, key: Key, reason: String) {
        let (mut name, mut entity) = (None, None);
        if let Some(active) = self.active.get_mut(&key) {
            active.transfer.problems += 1;
            set(&self.shared, &active.transfer);
            (name, entity) = (Some(active.transfer.name.clone()), Some(active.transfer.id.clone()));
        }
        ctx.status.count("file_packet_problems", 1);
        let body = json!({"reason": reason, "seq": key.1, "source_entity": key.0, "name": name, "transfer": entity});
        publish(ctx, NewRecord::new(KIND_PROBLEM, body)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_transfer_is_remembered_for_a_time_and_among_a_number() {
        let (mut ended, now) = (Ended::default(), Instant::now());
        ended.push((42, 1), now);
        let just_before = now + LATE - Duration::from_millis(1);
        assert!(ended.holds((42, 1), true, now) && ended.holds((42, 1), true, just_before));
        // After a restart of the flight software the number is that of a new file.
        assert!(!ended.holds((42, 1), true, now + LATE));
        // File data and EOF PDUs start nothing, however late.
        assert!(ended.holds((42, 1), false, now + LATE * 1000));
        assert!(!ended.holds((42, 2), true, now) && !ended.holds((43, 1), false, now));

        // A transfer that ended again is remembered from its last end, once.
        ended.push((42, 1), now + LATE);
        assert!(ended.holds((42, 1), true, now + LATE) && ended.0.len() == 1);
        for transaction in 2..=REMEMBERED as u64 + 1 {
            ended.push((42, transaction), now);
        }
        assert_eq!(ended.0.len(), REMEMBERED);
        assert!(!ended.holds((42, 1), false, now) && ended.holds((42, 2), false, now));
    }
}
