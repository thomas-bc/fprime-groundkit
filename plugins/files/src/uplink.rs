//! The uplink queue (FIL-1, FIL-4, FIL-5): one file at a time, as file packets, or as the PDUs of a
//! CFDP class 1 transaction with the option `protocol = cfdp`.

use crate::cfdp::pdu::{self, Pdu};
use crate::packet::{self, Checksum, FilePacket};
use crate::{publish, Options, Shared, Transfer, TransferState, KIND_UPLINK};
use groundkit_core::kinds::{self, EventBody};
use groundkit_core::{async_trait, Context, Filter, Handler, PacketMeta, Record, RecordStream, Result, SendError};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// How often the link state is looked at when nothing else happens.
const POLL: Duration = Duration::from_millis(100);

/// How long after the end packet the flight side is watched for its answer, in seconds, unless the option
/// `confirm` names another time; the next file of the queue waits meanwhile. `FileReceived` of
/// `Svc.FileUplink` for the destination ends the wait as `finished`, a refusal as `failed`; without either
/// the transfer ends as `sent`: nothing says the file arrived.
///
/// The queue waits as long for `UplinkCanceled` after the cancel packet of a file that did not end well:
/// that event comes after every event about the packets sent before it, by the same path as the answer
/// to an end packet; without it a flight side that reports nothing stops no queue.
pub(crate) const CONFIRM: f64 = 2.0;

/// The same wait with CFDP, for `RxFileTransferCompleted` and `RxFileTransferFailed` of `CfdpManager`,
/// which reports in its 1 Hz cycle, at times some cycles after the EOF PDU.
pub(crate) const CFDP_CONFIRM: f64 = 5.0;

/// CFDP: `CfdpManager` holds at most `MaxSimultaneousRx` (5) receptions, drops the PDUs of any further
/// one, and holds one that ended for twice its `ack_timer` (2 s), counted in its 1 Hz cycles: a
/// transaction starts when fewer than `CFDP_HELD` of the last ones ended less than `CFDP_HOLD` ago.
const CFDP_HELD: usize = 5;
const CFDP_HOLD: Duration = Duration::from_secs(5);

/// How many destinations of files that ended `sent` are remembered; the oldest are forgotten.
const OWED: usize = 500;

/// The warnings of `Svc.FileUplink` that say a file is not received as sent.
const REFUSALS: [&str; 7] = [
    "BadChecksum",
    "FileOpenError",
    "FileWriteError",
    "InvalidReceiveMode",
    "PacketOutOfBounds",
    "PacketOutOfOrder",
    "DecodeError",
];

/// The type of a start packet, as `InvalidReceiveMode` names it.
const START: u64 = 0;

/// What an event says about the transfer in progress.
#[derive(Debug, PartialEq)]
pub(crate) enum Seen {
    Received,
    Failed(String),
}

/// What an event record says about the uplink to `destination`. A refusal that names a file counts for
/// that file only; one that names none counts for the transfer the flight software is receiving.
/// `InvalidReceiveMode` for a start packet is no refusal: `Svc.FileUplink` closes the file that was left
/// unfinished and receives the new one.
pub(crate) fn seen(record: &Record, destination: &str) -> Option<Seen> {
    if record.kind != kinds::EVENT {
        return None;
    }
    let event: EventBody = kinds::read(&record.body);
    let reason = || Seen::Failed(format!("the flight software reported {}: {}", event.name, event.display_text));
    if event.severity == "FATAL" {
        return Some(reason());
    }
    let short = event.name.rsplit('.').next().unwrap_or_default();
    let file = event.args["fileName"].as_str();
    if short == "FileReceived" {
        return file.is_some_and(|file| names(file, destination)).then_some(Seen::Received);
    }
    let unfinished = short == "InvalidReceiveMode" && event.args["packetType"] == START;
    let warning = event.severity == "WARNING_HI" && REFUSALS.contains(&short) && !unfinished;
    (warning && file.is_none_or(|file| names(file, destination))).then(reason)
}

/// The file a `FileReceived` or a refusal of `Svc.FileUplink` names: the answer to one file sent there.
fn answered(record: &Record) -> Option<String> {
    if record.kind != kinds::EVENT {
        return None;
    }
    let event: EventBody = kinds::read(&record.body);
    let short = event.name.rsplit('.').next().unwrap_or_default();
    let answer = short == "FileReceived" || (event.severity == "WARNING_HI" && REFUSALS.contains(&short));
    event.args["fileName"].as_str().filter(|_| answer).map(str::to_string)
}

/// Whether the record is a `FileReceived`.
fn receipt(record: &Record) -> bool {
    record.kind == kinds::EVENT && kinds::read::<EventBody>(&record.body).name.ends_with(".FileReceived")
}

/// Whether the record is a warning of `REFUSALS`; a FATAL event is none.
fn refusal(record: &Record) -> bool {
    if record.kind != kinds::EVENT {
        return false;
    }
    let event: EventBody = kinds::read(&record.body);
    event.severity == "WARNING_HI" && REFUSALS.contains(&event.name.rsplit('.').next().unwrap_or_default())
}

/// Whether the record is the answer of `Svc.FileUplink` to a cancel packet.
fn canceled(record: &Record) -> bool {
    record.kind == kinds::EVENT && kinds::read::<EventBody>(&record.body).name.ends_with(".UplinkCanceled")
}

/// The shortest file name of an event that is taken as the start of a longer destination: the flight
/// software cuts the name to the size of the event string (40 bytes in stock F Prime), possibly inside
/// a character, which then reads as U+FFFD.
const CUT: usize = 36;

/// Whether the file name of an event is `destination`, whole or cut by the flight software.
pub(crate) fn names(file: &str, destination: &str) -> bool {
    let kept = file.trim_end_matches('\u{fffd}');
    file == destination || (kept.len() >= CUT && destination.starts_with(kept))
}

pub(crate) struct UplinkHandler {
    pub shared: Arc<Shared>,
    pub options: Options,
    /// Transfers whose end packet is sent and whose outcome is not known yet.
    pub unconfirmed: Vec<Unconfirmed>,
    /// F Prime: the destinations of the files that ended `sent`. The flight side may still answer each; its
    /// events name the destination only, so the next answer that names one is taken as the late one and
    /// says nothing of a later file sent there.
    owed: std::collections::VecDeque<String>,
    /// F Prime: the last file that ended `finished`, until `CONFIRM` after its end packet or until the next
    /// file starts. A refusal that comes after its receipt meanwhile fails it.
    confirmed: Option<Unconfirmed>,
    /// CFDP: the sequence number of the last transaction, and when the last `CFDP_HELD` ended.
    transaction: u32,
    ended: std::collections::VecDeque<tokio::time::Instant>,
    /// F Prime: the index of the packet after the last one sent.
    seq: u32,
    /// F Prime: until when the queue waits for `UplinkCanceled` after a cancel packet.
    settling: Option<tokio::time::Instant>,
}

pub(crate) struct Unconfirmed {
    id: String,
    destination: String,
    /// CFDP: the sequence number of its transaction.
    transaction: u32,
    until: tokio::time::Instant,
}

/// What is sent so far of the file being sent.
#[derive(Default)]
struct Progress {
    /// F Prime: the index of the next packet. CFDP: the sequence number of the transaction.
    seq: u32,
    offset: u64,
    checksum: Checksum,
    /// The start packet is sent and no packet since was refused by the link: a cancel packet can be sent.
    open: bool,
}

/// Why a transfer stopped before its end packet.
enum Stop {
    Canceled,
    Failed(String),
    /// The link is not connected: the queue pauses as well (FIL-4).
    LinkLost,
}

/// The queue is in memory only: when the handler stops, however it does, the copies of the uplinks that
/// have not ended are removed, since no later run would send or remove them.
struct Stopped {
    shared: Arc<Shared>,
    directory: Option<std::path::PathBuf>,
}

impl Drop for Stopped {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.stopped = true;
        for transfer in state.uplinks.iter().filter(|t| !t.ended()) {
            if let Some(directory) = &self.directory {
                let _ = std::fs::remove_file(directory.join(&transfer.id));
            }
        }
    }
}

#[async_trait]
impl Handler for UplinkHandler {
    fn subscription(&self) -> Filter {
        // Events tell how the flight side took a transfer; its own records are read and dropped.
        Filter::kinds(&[KIND_UPLINK, kinds::EVENT])
    }

    async fn run(mut self: Box<Self>, ctx: Context, mut records: RecordStream) -> Result<()> {
        self.options.in_run(&ctx);
        let _stopped = Stopped { shared: self.shared.clone(), directory: self.options.uplink_dir().ok() };
        if let Some(hint) = crate::protocol_hint(&ctx.dictionary, self.options.cfdp.is_some()) {
            tracing::warn!("{hint}");
            ctx.status.warn(&hint);
        }
        let mut shutdown = ctx.shutdown.clone();
        // The queue runs from the start. It pauses when a link that
        // was connected is lost (FIL-4) or when the operator asks; before the first connection
        // files wait in the queue.
        let mut was_connected = false;
        loop {
            let connected = ctx.status.link() == groundkit_core::LinkState::Connected;
            if was_connected && !connected {
                self.shared.state().paused = true;
            }
            was_connected = connected;
            let next = {
                let mut state = self.shared.state();
                // CFDP: the flight software has no room yet for one more transaction; the queue waits.
                let held = self.ended.len() == CFDP_HELD && self.ended[CFDP_HELD - 1].elapsed() < CFDP_HOLD;
                // F Prime: the events of `Svc.FileUplink` name no transfer, so the next file waits until
                // those about the last one are in.
                let settling = self.settling.is_some_and(|until| tokio::time::Instant::now() < until);
                let held = held || settling || (self.options.cfdp.is_none() && !self.unconfirmed.is_empty());
                // A stop of the GDS starts no file: the flight side would open its destination for nothing.
                let paused = state.paused || !connected || held || ctx.shutdown.is_cancelled();
                state.uplinks.iter_mut().find(|t| t.state == TransferState::Queued && !paused).map(|t| {
                    t.state = TransferState::Transferring;
                    t.started = Transfer::now();
                    t.clone()
                })
            };
            // Records are read also when idle so that the subscription never lags.
            while let Ok(Some(record)) = tokio::time::timeout(Duration::ZERO, records.next()).await {
                self.settle(&ctx, Some(&record)).await;
            }
            self.settle(&ctx, None).await;
            let Some(transfer) = next else {
                tokio::select! {
                    _ = shutdown.cancelled() => return Ok(()),
                    _ = self.shared.wake.notified() => {}
                    record = records.next() => match record {
                        Some(record) => self.settle(&ctx, Some(&record)).await,
                        None => return Ok(()),
                    },
                    _ = tokio::time::sleep(POLL) => {}
                }
                continue;
            };
            publish(&ctx, transfer.record(KIND_UPLINK)).await;
            // A refusal that names no file is from here on about this file.
            self.confirmed = None;
            let transaction = self.transaction.wrapping_add(1);
            self.transaction = transaction;
            let outcome = self.transfer(&ctx, &transfer, transaction, &mut records).await;
            if self.options.cfdp.is_some() {
                self.ended.truncate(CFDP_HELD - 1);
                self.ended.push_front(tokio::time::Instant::now());
            }
            if matches!(outcome, Err(Stop::LinkLost)) {
                self.shared.state().paused = true;
            }
            was_connected = ctx.status.link() == groundkit_core::LinkState::Connected;
            let ended = self.update(&transfer.id, |t| {
                // The end time is when the end packet is sent.
                t.ended = Transfer::now();
                match outcome {
                    Ok(()) => {}
                    Err(Stop::Canceled) => t.state = TransferState::Canceled,
                    Err(Stop::Failed(reason)) => (t.state, t.reason) = (TransferState::Failed, Some(reason)),
                    Err(Stop::LinkLost) => {
                        (t.state, t.reason) = (TransferState::Failed, Some("the link is not connected".into()))
                    }
                }
            });
            // The staged copy is of no use once the transfer has ended.
            if let Ok(directory) = self.options.uplink_dir() {
                let _ = tokio::fs::remove_file(directory.join(&ended.id)).await;
            }
            publish(&ctx, ended.record(KIND_UPLINK)).await;
            if !ended.ended() {
                let until = tokio::time::Instant::now() + self.options.confirm;
                self.unconfirmed.push(Unconfirmed { id: ended.id, destination: ended.destination, transaction, until });
            }
        }
    }
}

impl UplinkHandler {
    pub fn new(shared: Arc<Shared>, options: Options) -> Self {
        // CFDP: `CfdpManager` remembers an ended transaction for a while and ignores its sequence number
        // meanwhile, so the numbers of this run do not start where those of the last run did.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        UplinkHandler {
            shared,
            options,
            unconfirmed: Vec::new(),
            owed: Default::default(),
            confirmed: None,
            transaction: now as u32,
            ended: Default::default(),
            seq: 0,
            settling: None,
        }
    }

    /// What an event record says about an uplink.
    fn seen(&self, record: &Record, destination: &str, transaction: u32) -> Option<Seen> {
        match self.options.cfdp {
            Some(entities) => crate::cfdp::seen(record, entities.ground, transaction),
            None => seen(record, destination),
        }
    }

    /// Change the transfer in the shared list and return its new value.
    fn update(&self, id: &str, change: impl FnOnce(&mut Transfer)) -> Transfer {
        let mut state = self.shared.state();
        let transfer = state.uplinks.iter_mut().find(|t| t.id == id).expect("an active uplink stays in the list");
        change(transfer);
        transfer.clone()
    }

    /// Send one packet. No answer within the time-out is no progress (FIL-5).
    async fn send(&self, ctx: &Context, sent: &mut Progress, file_packet: FilePacket) -> Result<(), Stop> {
        let descriptor = packet::descriptor(&ctx.dictionary);
        let bytes = match self.options.cfdp {
            None => packet::encode(&descriptor, sent.seq, &file_packet),
            // The same packet type field, then the PDU: `CfdpManager` takes it off before it reads the PDU.
            Some(entities) => {
                let header = pdu::Header {
                    source_entity: entities.ground.into(),
                    destination_entity: entities.flight.into(),
                    transaction: sent.seq.into(),
                    acknowledged: false,
                };
                let eof = |condition| Pdu::Eof { condition, checksum: sent.checksum.0, size: sent.offset };
                let (pdu, data) = match file_packet {
                    FilePacket::Start { size, source, destination } => {
                        let text = |bytes| String::from_utf8(bytes).unwrap_or_default();
                        let (source, destination) = (text(source), text(destination));
                        (Pdu::Metadata { size: size.into(), source, destination, modular_checksum: true }, Vec::new())
                    }
                    FilePacket::Data { offset, data } => {
                        (Pdu::FileData { offset: offset.into(), length: data.len() }, data)
                    }
                    FilePacket::End { .. } => (eof(0), Vec::new()),
                    FilePacket::Cancel => (eof(pdu::CANCELED), Vec::new()),
                };
                // The packet type, in the bytes of the descriptor, then the PDU.
                let mut bytes = descriptor;
                bytes.extend(pdu::encode(pdu::WIDTH, &header, &pdu, &data).map_err(Stop::Failed)?);
                bytes
            }
        };
        if self.options.cfdp.is_none() {
            sent.seq = sent.seq.wrapping_add(1);
        }
        let meta = PacketMeta::default();
        let sending = ctx.uplink.send_packet(&bytes, &meta, "files", false);
        let outcome = match tokio::time::timeout(self.options.timeout, sending).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(SendError::LinkDown)) => Err(Stop::LinkLost),
            Ok(Err(e)) => Err(Stop::Failed(e.to_string())),
            Err(_) => Err(Stop::Failed(format!("no progress for {} s", self.options.timeout.as_secs_f64()))),
        };
        sent.open = outcome.is_ok();
        outcome
    }

    /// F Prime: tell the flight side that the file it may still hold open has ended, and hold the queue
    /// until it answers: its events about the packets of that file are then all in.
    async fn cancel(&mut self, ctx: &Context) {
        let mut sent = Progress { seq: self.seq, ..Progress::default() };
        let _ = self.send(ctx, &mut sent, FilePacket::Cancel).await;
        self.seq = sent.seq;
        self.settling = Some(tokio::time::Instant::now() + self.options.confirm);
    }

    /// After an end packet: finished on `FileReceived`; failed when the link goes away or the flight
    /// software refuses the file; `sent` when the time of the option `confirm` has passed without either.
    async fn settle(&mut self, ctx: &Context, record: Option<&Record>) {
        if record.is_some_and(canceled) {
            self.settling = None;
        }
        let connected = ctx.status.link() == groundkit_core::LinkState::Connected;
        let now = tokio::time::Instant::now();
        // The answer owed to a file that ended `sent`: a receipt among them confirms no file.
        let owed = record.and_then(answered).and_then(|file| self.owed.iter().position(|d| names(&file, d)));
        let late = owed.and_then(|at| self.owed.remove(at)).is_some() && record.is_some_and(receipt);
        if let Some(item) = self.confirmed.take_if(|item| now >= item.until || !late) {
            let refused = record.filter(|r| now < item.until && refusal(r)).and_then(|r| seen(r, &item.destination));
            if let Some(Seen::Failed(reason)) = refused {
                let failed = self.update(&item.id, |t| (t.state, t.reason) = (TransferState::Failed, Some(reason)));
                publish(ctx, failed.record(KIND_UPLINK)).await;
            } else if now < item.until {
                self.confirmed = Some(item);
            }
        }
        let mut waiting = Vec::new();
        for item in std::mem::take(&mut self.unconfirmed) {
            let outcome = match record.and_then(|r| self.seen(r, &item.destination, item.transaction)) {
                _ if !connected => Some(Err(Some("the link is not connected".to_string()))),
                Some(Seen::Received) if late => None,
                Some(Seen::Received) => Some(Ok(())),
                Some(Seen::Failed(reason)) => Some(Err(Some(reason))),
                None if now >= item.until => Some(Err(None)),
                None => None,
            };
            let Some(outcome) = outcome else {
                waiting.push(item);
                continue;
            };
            if self.options.cfdp.is_none() && connected && matches!(outcome, Err(Some(_))) {
                self.cancel(ctx).await;
            }
            let ended = self.update(&item.id, |t| match outcome {
                Ok(()) => t.state = TransferState::Finished,
                Err(Some(reason)) => (t.state, t.reason) = (TransferState::Failed, Some(reason)),
                Err(None) => {
                    t.state = TransferState::Sent;
                    t.reason = Some("every packet is sent; the flight software did not confirm the file".into());
                }
            });
            publish(ctx, ended.record(KIND_UPLINK)).await;
            if self.options.cfdp.is_none() && ended.state == TransferState::Sent {
                self.owed.retain(|d| *d != item.destination);
                self.owed.push_back(item.destination);
                self.owed.drain(..self.owed.len().saturating_sub(OWED));
            } else if self.options.cfdp.is_none() && ended.state == TransferState::Finished {
                self.confirmed = Some(item);
            }
        }
        self.unconfirmed = waiting;
    }

    /// Send the file. F Prime: one given up after its start packet ends with a cancel packet, or the
    /// flight side would still be receiving it when the next file starts.
    async fn transfer(
        &mut self,
        ctx: &Context,
        transfer: &Transfer,
        transaction: u32,
        records: &mut RecordStream,
    ) -> Result<(), Stop> {
        let mut sent = Progress::default();
        let outcome = self.packets(ctx, transfer, transaction, records, &mut sent).await;
        if self.options.cfdp.is_none() {
            self.seq = sent.seq;
            match outcome {
                Err(Stop::Failed(_)) if sent.open => self.cancel(ctx).await,
                Err(Stop::Canceled) => self.settling = Some(tokio::time::Instant::now() + self.options.confirm),
                _ => {}
            }
        }
        outcome
    }

    /// Start packet, data packets, end packet.
    async fn packets(
        &mut self,
        ctx: &Context,
        transfer: &Transfer,
        transaction: u32,
        records: &mut RecordStream,
        sent_so_far: &mut Progress,
    ) -> Result<(), Stop> {
        let failed = |e: std::io::Error| Stop::Failed(format!("{}: {e}", transfer.name));
        let path = self.options.uplink_dir().map_err(Stop::Failed)?.join(&transfer.id);
        let mut file = tokio::fs::File::open(&path).await.map_err(failed)?;
        if self.options.cfdp.is_some() {
            sent_so_far.seq = transaction;
        }
        if ctx.shutdown.is_cancelled() {
            return Err(Stop::Canceled);
        }
        let start = FilePacket::Start {
            size: transfer.size as u32,
            source: transfer.source.clone().into_bytes(),
            destination: transfer.destination.clone().into_bytes(),
        };
        self.send(ctx, sent_so_far, start).await?;
        let (mut offset, mut percent) = (0u64, 0);
        let size = transfer.chunk.unwrap_or(self.options.chunk);
        let cooldown = transfer.cooldown.unwrap_or(self.options.cooldown);
        let mut chunk = vec![0; size];
        // With a list of packets (`Select Packets`): packet `n` is the
        // chunk at `(n - 1) * chunk size`; the file ends after the last of the list. The route refuses a list
        // that names a packet beyond the end of the file; one that came here all the same ends the file there.
        let mut listed = transfer.packets.as_ref().map(|list| list.iter());
        let mut sent = 0u64;
        let shared = self.shared.clone();
        let stopped = || {
            let state = shared.state();
            state.paused || state.uplinks.iter().any(|t| t.id == transfer.id && t.cancel) || ctx.shutdown.is_cancelled()
        };
        let mut shutdown = ctx.shutdown.clone();
        loop {
            // The time between two packets ends early when the operator cancels or pauses, or the GDS stops.
            let next = tokio::time::Instant::now() + cooldown;
            while !stopped() {
                tokio::select! {
                    _ = tokio::time::sleep_until(next) => break,
                    _ = shared.wake.notified() => {}
                    _ = shutdown.cancelled() => {}
                }
            }
            let stopped = stopped();
            if ctx.status.link() != groundkit_core::LinkState::Connected {
                return Err(Stop::LinkLost);
            }
            while let Ok(Some(record)) = tokio::time::timeout(Duration::ZERO, records.next()).await {
                self.settle(ctx, Some(&record)).await;
                if let Some(Seen::Failed(reason)) = self.seen(&record, &transfer.destination, transaction) {
                    return Err(Stop::Failed(reason));
                }
            }
            // Pausing the queue cancels the file being sent.
            if stopped {
                self.send(ctx, sent_so_far, FilePacket::Cancel).await?;
                return Err(Stop::Canceled);
            }
            let length = match listed.as_mut().map(Iterator::next) {
                Some(None) => 0,
                Some(Some(number)) => {
                    offset = (number - 1).saturating_mul(size as u64);
                    // A number beyond the end of the file ends it; its offset may be one no seek takes.
                    if offset >= transfer.size {
                        0
                    } else {
                        file.seek(std::io::SeekFrom::Start(offset)).await.map_err(failed)?;
                        read_chunk(&mut file, &mut chunk).await.map_err(failed)?
                    }
                }
                None => read_chunk(&mut file, &mut chunk).await.map_err(failed)?,
            };
            // The size is in the start packet: never send more, even if the file grew.
            let length = length.min(transfer.size.saturating_sub(offset) as usize);
            if length == 0 {
                let end = FilePacket::End { checksum: sent_so_far.checksum.0 };
                self.send(ctx, sent_so_far, end).await?;
                return Ok(());
            }
            sent_so_far.checksum.update(&chunk[..length], offset);
            let data = FilePacket::Data { offset: offset as u32, data: chunk[..length].to_vec() };
            self.send(ctx, sent_so_far, data).await?;
            offset += length as u64;
            sent_so_far.offset = offset;
            sent += 1;
            // Of a list of packets, the part of the list that is sent.
            let done = match &transfer.packets {
                Some(list) => transfer.size * sent / list.len() as u64,
                None => offset,
            };
            let progress = self.update(&transfer.id, |t| t.done = done);
            // One record per percent, not one per packet.
            let now = done * 100 / transfer.size.max(1);
            if now != percent {
                percent = now;
                publish(ctx, progress.record(KIND_UPLINK)).await;
            }
        }
    }
}

/// Fill `chunk` unless the file ends first: every data packet but the last is full.
async fn read_chunk(file: &mut tokio::fs::File, chunk: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < chunk.len() {
        match file.read(&mut chunk[filled..]).await? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::{seen, Seen};
    use groundkit_core::serde_json::{json, Value};
    use groundkit_core::{Record, Timestamp};

    fn event(name: &str, severity: &str, args: Value) -> Record {
        let body = json!({"name": name, "severity": severity, "display_text": "text", "args": args});
        Record {
            seq: 1,
            run: 1,
            ground_time: Timestamp(0),
            kind: "fprime.event".into(),
            flight_time: None,
            id: None,
            entity: None,
            stored: true,
            raw: Default::default(),
            meta: Default::default(),
            body,
        }
    }

    #[test]
    fn only_the_event_of_the_flight_software_ends_an_uplink() {
        let long = format!("n9-ab{}.bin", "\u{e9}".repeat(30));
        assert!(super::names(&format!("n9-ab{}\u{fffd}", "\u{e9}".repeat(17)), &long));
        assert!(!super::names("n9", &long));
        assert!(!super::names("other.bin", "a.bin") && super::names("a.bin", "a.bin"));
        let to = "/dir/up.bin";
        let received = event("f.fileUplink.FileReceived", "ACTIVITY_HI", json!({"fileName": to}));
        assert_eq!(seen(&received, to), Some(Seen::Received));
        assert_eq!(seen(&received, "/other.bin"), None);
        // Stock Ref for a destination it cannot open: the transfer has failed, it is not finished.
        let refused = event("f.fileUplink.FileOpenError", "WARNING_HI", json!({"fileName": to}));
        assert!(matches!(seen(&refused, to), Some(Seen::Failed(reason)) if reason.contains("FileOpenError")));
        assert_eq!(seen(&refused, "/other.bin"), None);
        let mode = event("f.fileUplink.InvalidReceiveMode", "WARNING_HI", json!({"packetType": 1, "mode": 0}));
        assert!(matches!(seen(&mode, to), Some(Seen::Failed(_))));
        // A start packet that found a file left unfinished: warned about, and received.
        let unfinished = event("f.fileUplink.InvalidReceiveMode", "WARNING_HI", json!({"packetType": 0, "mode": 1}));
        assert_eq!(seen(&unfinished, to), None);
        // A warning of another component says nothing about the file.
        assert_eq!(seen(&event("f.cmdDisp.OpCodeError", "WARNING_HI", json!({})), to), None);
        assert!(matches!(seen(&event("f.x.Stop", "FATAL", json!({})), to), Some(Seen::Failed(_))));
    }

    /// FIL-7: a sixth transaction starts only once `CfdpManager` has let go of the first.
    #[tokio::test(start_paused = true)]
    async fn a_sixth_cfdp_transaction_waits_until_the_flight_side_has_room() {
        use crate::{Options, Shared, State, Transfer, TransferState};
        use groundkit_core::testing::{empty_dictionary, FakeGds};
        use groundkit_core::{Filter, Handler};
        use std::time::Duration;

        let store = std::env::temp_dir().join(format!("groundkit-files-cfdp-hold-{}", std::process::id()));
        std::fs::create_dir_all(store.join("uplink")).unwrap();
        let shared = std::sync::Arc::new(Shared {
            state: std::sync::Mutex::new(State::default()),
            wake: tokio::sync::Notify::new(),
            default_directory: Some(store.clone()),
            started: 0,
        });
        for _ in 0..=super::CFDP_HELD {
            let id = shared.new_id("up");
            std::fs::write(store.join("uplink").join(&id), b"").unwrap();
            shared.state().uplinks.push(Transfer::new(id, TransferState::Queued));
        }
        let mut config = groundkit_core::PluginConfig::default();
        config.set("protocol", "cfdp");
        let options = Options::read(&config, &Some(store.clone())).unwrap();
        let gds = FakeGds::start(&[], empty_dictionary()).await.unwrap();
        let ctx = gds.context("files");
        let records = ctx.records.subscribe(Filter::kinds(&["fprime.event"]), None);
        let queue = tokio::spawn(Box::new(super::UplinkHandler::new(shared.clone(), options)).run(ctx, records));

        let queued = || shared.state().uplinks.iter().filter(|t| t.state == TransferState::Queued).count();
        tokio::time::sleep(super::CFDP_HOLD - Duration::from_secs(1)).await;
        assert_eq!(queued(), 1, "the sixth file waits");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(queued(), 0, "the sixth file is sent once the first is no longer held");
        queue.abort();
        let _ = std::fs::remove_dir_all(&store);
    }

    /// The record kinds the queue reads, and one more for the records that pass meanwhile.
    struct Kinds;

    impl groundkit_core::Plugin for Kinds {
        fn manifest(&self) -> groundkit_core::Manifest {
            groundkit_core::Manifest { name: "events", version: "1", ..Default::default() }
        }
        fn register(&self, reg: &mut groundkit_core::Registry) -> groundkit_core::Result<()> {
            reg.add_kind(groundkit_core::KindSpec::new("fprime.event", "an event"))?;
            reg.add_kind(groundkit_core::KindSpec::new(super::KIND_UPLINK, "an uplink"))?;
            reg.add_kind(groundkit_core::KindSpec::new("t.other", "any other record"))
        }
    }

    /// A queue that falls behind between two packets reads on from where it subscribed: an event
    /// stored before that (one of an earlier run, with `--database`) says nothing about its file.
    #[tokio::test(start_paused = true)]
    async fn an_upload_is_not_stopped_by_an_event_from_before_the_queue_started() {
        use crate::{Options, Shared, State, Transfer, TransferState};
        use groundkit_core::testing::{empty_dictionary, FakeGds};
        use groundkit_core::{Handler, NewRecord};
        use std::time::Duration;

        let store = std::env::temp_dir().join(format!("groundkit-files-earlier-event-{}", std::process::id()));
        std::fs::create_dir_all(store.join("uplink")).unwrap();
        let shared = std::sync::Arc::new(Shared {
            state: std::sync::Mutex::new(State::default()),
            wake: tokio::sync::Notify::new(),
            default_directory: Some(store.clone()),
            started: 0,
        });
        let id = shared.new_id("up");
        std::fs::write(store.join("uplink").join(&id), b"hello").unwrap();
        let mut transfer = Transfer::new(id, TransferState::Queued);
        (transfer.size, transfer.destination) = (5, "/seq/a.bin".into());
        // Long enough for the records below to pass between the start packet and the data packet.
        transfer.cooldown = Some(Duration::from_secs(4));
        shared.state().uplinks.push(transfer);

        let gds = FakeGds::start(&[&Kinds], empty_dictionary()).await.unwrap();
        let records = gds.core.records.clone();
        let fatal = json!({"name": "f.fatalHandler.Stopped", "severity": "FATAL", "display_text": "text", "args": {}});
        records.publish(NewRecord::new("fprime.event", fatal)).await.unwrap();
        records.flush().await;

        let options = Options::read(&groundkit_core::PluginConfig::default(), &Some(store.clone())).unwrap();
        let queue = Box::new(super::UplinkHandler::new(shared.clone(), options));
        let stream = records.subscribe(queue.subscription(), None);
        let queue = tokio::spawn(queue.run(gds.context("files"), stream));
        // The start packet is on the link: the queue waits before the data packet.
        while gds.link.sent().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // More than a subscriber queue holds.
        for _ in 0..20_000 {
            records.publish(NewRecord::new("t.other", json!({}))).await.unwrap();
        }
        records.flush().await;

        let ended = || shared.state().uplinks.iter().find(|t| t.ended()).cloned();
        let ended = loop {
            match ended() {
                Some(transfer) => break transfer,
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        };
        queue.abort();
        let _ = std::fs::remove_dir_all(&store);
        assert_eq!(gds.core.status.snapshot()["counters"]["subscriber_lagged"], json!(1));
        assert_eq!(ended.state, TransferState::Sent, "{:?}", ended.reason);
    }

    /// FIL-1: with `confirm` above the two seconds of the default, a `FileReceived` that a slow downlink
    /// brings later than that still ends the uplink as finished.
    #[tokio::test(start_paused = true)]
    async fn an_answer_later_than_two_seconds_confirms_the_uplink_when_the_option_allows_it() {
        use crate::{Options, Shared, State, Transfer, TransferState};
        use groundkit_core::testing::{empty_dictionary, FakeGds};
        use groundkit_core::{Filter, Handler};
        use std::time::Duration;

        let store = std::env::temp_dir().join(format!("groundkit-files-confirm-{}", std::process::id()));
        std::fs::create_dir_all(store.join("uplink")).unwrap();
        let shared = std::sync::Arc::new(Shared {
            state: std::sync::Mutex::new(State::default()),
            wake: tokio::sync::Notify::new(),
            default_directory: Some(store.clone()),
            started: 0,
        });
        let id = shared.new_id("up");
        std::fs::write(store.join("uplink").join(&id), b"").unwrap();
        let mut transfer = Transfer::new(id, TransferState::Queued);
        transfer.destination = "/dir/late.bin".into();
        shared.state().uplinks.push(transfer);
        let mut config = groundkit_core::PluginConfig::default();
        config.set("confirm", "10");
        let options = Options::read(&config, &Some(store.clone())).unwrap();
        assert_eq!(options.confirm, Duration::from_secs(10));
        /// The record kind of events, which the events plugin registers in a GDS.
        struct EventKind;
        impl groundkit_core::Plugin for EventKind {
            fn manifest(&self) -> groundkit_core::Manifest {
                groundkit_core::Manifest { name: "events", version: "1", ..Default::default() }
            }
            fn register(&self, reg: &mut groundkit_core::Registry) -> groundkit_core::Result<()> {
                reg.add_kind(groundkit_core::KindSpec::new("fprime.event", "an event"))
            }
        }
        let gds = FakeGds::start(&[&EventKind], empty_dictionary()).await.unwrap();
        let ctx = gds.context("files");
        let records = ctx.records.subscribe(Filter::kinds(&["fprime.event"]), None);
        let queue = tokio::spawn(Box::new(super::UplinkHandler::new(shared.clone(), options)).run(ctx, records));

        let state = || shared.state().uplinks[0].state;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(state(), TransferState::Transferring, "the answer is still waited for after 5 s");
        let body = json!({"name": "f.fileUplink.FileReceived", "severity": "ACTIVITY_HI",
            "args": {"fileName": "/dir/late.bin"}, "display_text": ""});
        gds.context("events").records.publish(groundkit_core::NewRecord::new("fprime.event", body)).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(state(), TransferState::Finished);
        queue.abort();
        let _ = std::fs::remove_dir_all(&store);

        // Without the option the times are those of before; a time that is no time is refused.
        let read = |protocol: Option<&str>, confirm: Option<&str>| {
            let mut config = groundkit_core::PluginConfig::default();
            for (name, value) in [("protocol", protocol), ("confirm", confirm)] {
                if let Some(value) = value {
                    config.set(name, value);
                }
            }
            Options::read(&config, &None).map(|o| o.confirm)
        };
        assert_eq!(read(None, None).unwrap(), Duration::from_secs(2));
        assert_eq!(read(Some("cfdp"), None).unwrap(), Duration::from_secs(5));
        assert_eq!(read(Some("cfdp"), Some("0.5")).unwrap(), Duration::from_millis(500));
        assert!(read(None, Some("-1")).is_err() && read(None, Some("nan")).is_err());
    }

    #[test]
    fn only_an_event_of_its_own_transaction_ends_an_uplink() {
        use crate::cfdp::seen;
        let event =
            |name: &str, severity: &str, args| event(&format!("FileHandlingCfdp.cfdpManager.{name}"), severity, args);
        let ours = json!({"cfdpClass": "CLASS_1", "seqNum": 7, "srcEid": 100, "destFile": "a.bin"});
        let says = |name: &str, args| seen(&event(name, "WARNING_LO", args), 100, 7);
        assert_eq!(says("RxFileTransferCompleted", ours.clone()), Some(Seen::Received));
        assert!(
            matches!(says("RxFileTransferFailed", ours.clone()), Some(Seen::Failed(reason)) if reason.contains("text"))
        );
        let dropped = json!({"srcEid": 100, "transactionSeq": 7});
        assert!(matches!(says("RxTransactionLimitReached", dropped), Some(Seen::Failed(_))));
        // Another transaction, another entity, a downlink, and an event that ends nothing.
        for (name, args) in [
            ("RxFileTransferCompleted", json!({"seqNum": 8, "srcEid": 100})),
            ("RxFileTransferFailed", json!({"seqNum": 7, "srcEid": 42})),
            ("TxFileTransferCompleted", ours.clone()),
            ("MetadataReceived", json!({"transactionSeq": 7})),
            ("RxCrcMismatch", ours.clone()),
        ] {
            assert_eq!(says(name, args), None, "{name}");
        }
        // The flight software stopped: whatever it was receiving is lost.
        assert!(matches!(seen(&event("Assert", "FATAL", json!({})), 100, 7), Some(Seen::Failed(_))));
    }
}
