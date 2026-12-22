//! File downlink (FIL-2, FIL-3, FIL-11): file packets into a file, with progress records.

use crate::packet::{self, Checksum, FilePacket};
use crate::{
    downlink_name, path_inside, publish, Options, Shared, State, Transfer, TransferState, INCOMPLETE, KIND_DOWNLINK,
    KIND_PACKET, KIND_PROBLEM, PARTIAL,
};
use groundkit_core::serde_json::json;
use groundkit_core::{async_trait, Context, Filter, Handler, NewRecord, RecordStream, Result};
use std::collections::BTreeMap;
use std::io::SeekFrom;
use std::sync::Arc;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::time::Instant;

/// The transfer in progress.
struct Active {
    transfer: Transfer,
    /// `None`: the file could not be created; its packets are discarded until the end.
    file: Option<File>,
    /// Where the bytes are written until the transfer is finished: `<PARTIAL>/<name>`.
    part: std::path::PathBuf,
    /// The checksum of the bytes in the file, kept as they are written.
    checksum: Checksum,
    /// Sequence index of the next packet.
    expected: u32,
    /// The sequence indices passed over that have not come since: the first of each range, and its end (excluded).
    missing: BTreeMap<u32, u32>,
    /// Where the next data packet is expected; `None` before the first one (`SendPartial` starts anywhere).
    seek: Option<u64>,
    last_packet: Instant,
}

pub(crate) struct DownlinkHandler {
    shared: Arc<Shared>,
    options: Options,
    active: Option<Active>,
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
            let deadline = self.active.as_ref().map(|a| a.last_packet + self.options.timeout);
            let timed_out = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = shutdown.cancelled() => {
                    self.end(&ctx, TransferState::Failed, Some("the GDS stopped".into())).await;
                    return Ok(());
                }
                _ = timed_out => {
                    let reason = format!("no data for {} s", self.options.timeout.as_secs_f64());
                    self.end(&ctx, TransferState::Failed, Some(reason)).await;
                }
                record = records.next() => match record {
                    Some(record) => self.packet(&ctx, &record.raw).await,
                    None => return Ok(()),
                },
            }
        }
    }
}

impl DownlinkHandler {
    pub fn new(shared: Arc<Shared>, options: Options) -> Self {
        DownlinkHandler { shared, options, active: None }
    }

    async fn packet(&mut self, ctx: &Context, raw: &[u8]) {
        // The decoder accepted these bytes; anything else is reported like any other problem.
        let (seq, file_packet) = match packet::decode(raw) {
            Ok(decoded) => decoded,
            Err(reason) => return self.problem(ctx, None, reason).await,
        };
        if let Some(active) = &mut self.active {
            active.last_packet = Instant::now();
        }
        let kind = file_packet.name();
        match file_packet {
            FilePacket::Start { size, source, destination } => self.start(ctx, seq, size, &source, &destination).await,
            FilePacket::Data { offset, data } => self.data(ctx, seq, offset, &data).await,
            FilePacket::End { checksum } => {
                self.check_seq(ctx, seq, kind).await;
                self.finish(ctx, seq, checksum).await;
            }
            FilePacket::Cancel => match self.active {
                Some(_) => self.end(ctx, TransferState::Canceled, None).await,
                None => self.problem(ctx, Some(seq), "cancel packet without a transfer in progress".into()).await,
            },
        }
    }

    async fn start(&mut self, ctx: &Context, seq: u32, size: u32, source: &[u8], destination: &[u8]) {
        if self.active.is_some() {
            self.problem(ctx, Some(seq), "start packet during a transfer; that transfer ends as failed".into()).await;
            self.end(ctx, TransferState::Failed, Some("another transfer started".into())).await;
        }
        let mut transfer = Transfer {
            source: String::from_utf8_lossy(source).into_owned(),
            destination: String::from_utf8_lossy(destination).into_owned(),
            size: u64::from(size),
            started: Transfer::now(),
            ..Transfer::new(self.shared.new_id("down"), TransferState::Transferring)
        };
        let path = self.options.downlink_dir().and_then(|directory| {
            let name = downlink_name(&transfer.destination)?;
            path_inside(&directory, &name)
        });
        let mut part = std::path::PathBuf::new();
        let created = match path {
            Ok(path) => {
                transfer.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // A file received earlier under this name is not touched before this one is whole.
                part = path.with_file_name(PARTIAL).join(&transfer.name);
                // What an earlier transfer left, or a link put there, is removed: never written through.
                let _ = tokio::fs::remove_file(&part).await;
                crate::create_new(&part).await.map_err(|e| e.to_string())
            }
            Err(reason) => Err(reason),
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
        self.active = Some(Active {
            transfer,
            file,
            part,
            checksum: Checksum::default(),
            expected: seq.wrapping_add(1),
            missing: BTreeMap::new(),
            seek: None,
            last_packet: Instant::now(),
        });
    }

    /// A sequence index that is not the next one: a lost, duplicated or reordered packet.
    async fn check_seq(&mut self, ctx: &Context, seq: u32, kind: &str) {
        let Some(active) = &mut self.active else { return };
        let expected = active.expected;
        active.expected = expected.max(seq.wrapping_add(1));
        if seq > expected {
            active.missing.insert(expected, seq);
        } else if let Some((&first, &end)) = active.missing.range(..=seq).next_back().filter(|(_, end)| seq < **end) {
            // It was not lost, only late.
            active.missing.remove(&first);
            active.missing.extend([(first, seq), (seq + 1, end)].into_iter().filter(|(first, end)| first < end));
        }
        if seq != expected {
            let what = if seq < expected { "duplicated or out of order" } else { "packets were lost" };
            self.problem(
                ctx,
                Some(seq),
                format!("{kind} packet has sequence index {seq}, expected {expected}: {what}"),
            )
            .await;
        }
    }

    async fn data(&mut self, ctx: &Context, seq: u32, offset: u32, data: &[u8]) {
        if self.active.is_none() {
            return self.problem(ctx, Some(seq), "data packet without a transfer in progress".into()).await;
        }
        self.check_seq(ctx, seq, "data").await;
        let Some(active) = &mut self.active else { return };
        let Some(file) = &mut active.file else { return };
        let (offset, end) = (u64::from(offset), u64::from(offset) + data.len() as u64);
        let problem = if end > active.transfer.size {
            Some(format!("data at offset {offset} ends after the file size {}; not written", active.transfer.size))
        } else if let Err(e) = write_at(file, offset, data, &mut active.transfer.done, &mut active.checksum).await {
            Some(format!("write failed: {e}"))
        } else {
            let seek = active.seek.unwrap_or(offset);
            if !data.is_empty() {
                active.seek = Some(end);
            }
            (offset != seek).then(|| format!("data at offset {offset}, expected offset {seek}"))
        };
        if let Some(reason) = problem {
            self.problem(ctx, Some(seq), reason).await;
        }
        let Some(active) = &self.active else { return };
        let percent = |done: u64| done * 100 / active.transfer.size.max(1);
        let before = set(&self.shared, &active.transfer);
        // One record per percent, not one per packet.
        if percent(before) != percent(active.transfer.done) {
            publish(ctx, active.transfer.record(KIND_DOWNLINK)).await;
        }
    }

    /// The end packet: the file is finished when no packet before it is missing and its checksum is the
    /// one the packet gives. The checksum alone does not tell: a lost packet of zeros leaves it as it is.
    async fn finish(&mut self, ctx: &Context, seq: u32, checksum: u32) {
        let Some(active) = &mut self.active else {
            return self.problem(ctx, Some(seq), "end packet without a transfer in progress".into()).await;
        };
        let Some(file) = &mut active.file else {
            // Already reported as failed when the file could not be created.
            self.active = None;
            return;
        };
        let found = file.flush().await.map(|_| active.checksum);
        // Fewer bytes than the start packet announced is what `SendPartial` sends (the size is that of
        // the whole file): finished when the checksum agrees, with the bytes received as the progress.
        let reason = match found {
            Err(e) => Some(format!("the file could not be written: {e}")),
            Ok(_) if !active.missing.is_empty() => {
                let count: u64 = active.missing.iter().map(|(first, end)| u64::from(end - first)).sum();
                let first = active.missing.keys().next().copied().unwrap_or_default();
                Some(format!("packets were lost: {count}, the first with sequence index {first}"))
            }
            Ok(found) if found.0 != checksum => {
                Some(format!("checksum is {:#010x}, the end packet says {checksum:#010x}", found.0))
            }
            Ok(_) => None,
        };
        let state = if reason.is_some() { TransferState::Failed } else { TransferState::Finished };
        self.end(ctx, state, reason).await;
    }

    async fn end(&mut self, ctx: &Context, state: TransferState, reason: Option<String>) {
        let Some(mut active) = self.active.take() else { return };
        active.transfer.lost = !active.missing.is_empty();
        // A transfer whose file could not be created has failed already.
        if let Some(file) = active.file.take() {
            close(&self.shared, ctx, &mut active.transfer, file, &active.part, state, reason).await;
        }
    }

    async fn problem(&mut self, ctx: &Context, seq: Option<u32>, reason: String) {
        let (mut name, mut entity) = (None, None);
        if let Some(active) = &mut self.active {
            active.transfer.problems += 1;
            self.shared
                .state()
                .downlinks
                .iter_mut()
                .filter(|t| t.id == active.transfer.id)
                .for_each(|t| t.problems += 1);
            (name, entity) = (Some(active.transfer.name.clone()), Some(active.transfer.id.clone()));
        }
        ctx.status.count("file_packet_problems", 1);
        let body = json!({"reason": reason, "seq": seq, "name": name, "transfer": entity});
        publish(ctx, NewRecord::new(KIND_PROBLEM, body)).await;
    }
}

/// Store the transfer in the shared list; returns the bytes it had there.
pub(crate) fn set(shared: &Shared, transfer: &Transfer) -> u64 {
    let mut state = shared.state();
    match state.downlinks.iter_mut().find(|t| t.id == transfer.id) {
        Some(listed) => std::mem::replace(listed, transfer.clone()).done,
        None => 0,
    }
}

/// End a transfer whose bytes are in `file`, at `<downlink>/<PARTIAL>/<name of the partial file>`.
pub(crate) async fn close(
    shared: &Shared,
    ctx: &Context,
    transfer: &mut Transfer,
    mut file: File,
    part: &std::path::Path,
    state: TransferState,
    reason: Option<String>,
) {
    // What was received is in the file before anyone is told that the transfer ended.
    let _ = file.flush().await;
    drop(file);
    (transfer.state, transfer.reason) = (state, reason);
    let directory = part.ancestors().nth(2).unwrap_or(std::path::Path::new("."));
    if state == TransferState::Finished {
        match keep(part, directory, &transfer.name).await {
            Ok(name) => transfer.name = name,
            Err(e) => {
                transfer.state = TransferState::Failed;
                transfer.reason = Some(format!("the received file could not be named: {e}"));
            }
        }
    } else if state == TransferState::Failed && transfer.lost {
        // The transfer keeps the name of its file: clients wait for that one. Cut, so that the ending fits
        // in the 255 bytes of a file name.
        let name = &transfer.name;
        let cut = (0..=name.len().min(240)).rev().find(|at| name.is_char_boundary(*at)).unwrap_or(0);
        let name = &name[..cut];
        let kept = match keep(part, directory, &format!("{name}{INCOMPLETE}")).await {
            Ok(name) => format!("the incomplete file is kept as {name}"),
            Err(e) => format!("the incomplete file could not be named: {e}"),
        };
        transfer.reason =
            Some(transfer.reason.iter().chain([&kept]).map(String::as_str).collect::<Vec<_>>().join("; "));
    } else {
        let _ = tokio::fs::remove_file(part).await;
    }
    transfer.ended = Transfer::now();
    set(shared, transfer);
    publish(ctx, transfer.record(KIND_DOWNLINK)).await;
}

/// Write `data` at `offset` of a file of `length` bytes and keep `length` and `checksum` those of the file.
/// The checksum is a sum: bytes that are replaced are read back and taken out of it, so a packet costs its
/// own size wherever it is written (a hole reads as zeros, which add nothing). Empty `data` changes nothing.
pub(crate) async fn write_at(
    file: &mut File,
    offset: u64,
    data: &[u8],
    length: &mut u64,
    checksum: &mut Checksum,
) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    file.seek(SeekFrom::Start(offset)).await?;
    let mut replaced = vec![0; length.saturating_sub(offset).min(data.len() as u64) as usize];
    if !replaced.is_empty() {
        file.read_exact(&mut replaced).await?;
        file.seek(SeekFrom::Start(offset)).await?;
    }
    file.write_all(data).await?;
    *length = (*length).max(offset + data.len() as u64);
    checksum.remove(&replaced, offset);
    checksum.update(data, offset);
    Ok(())
}

/// The names tried for a file that is kept: `name`, then `name.1` to `name.999`.
const NAMES: u32 = 1000;

/// Give the file `part` its name in `directory` and return that name: `name`, or
/// `name.1`, `name.2`, ... when earlier files of that name are there, which stay as they are. When none
/// of the names is free the file stays as `part`.
async fn keep(part: &std::path::Path, directory: &std::path::Path, name: &str) -> std::io::Result<String> {
    for n in 0..NAMES {
        let free = if n == 0 { name.to_string() } else { format!("{name}.{n}") };
        // `hard_link` fails when the name exists, so no file is ever replaced.
        match tokio::fs::hard_link(part, directory.join(&free)).await {
            Ok(()) => {
                tokio::fs::remove_file(part).await?;
                return Ok(free);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(format!(
        "{NAMES} files named {name} are there already; this one is kept as {}",
        part.display()
    )))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_finished_file_never_replaces_an_earlier_one() {
        let dir = std::env::temp_dir().join(format!("groundkit-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join(super::PARTIAL).join("a.bin");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        for (content, name) in [("first", "a.bin"), ("second", "a.bin.1"), ("third", "a.bin.2")] {
            std::fs::write(&part, content).unwrap();
            assert_eq!(super::keep(&part, &dir, "a.bin").await.unwrap(), name);
            assert!(!part.exists());
        }
        // A transfer that starts and does not finish writes its own file only.
        std::fs::write(&part, "partial").unwrap();
        for (name, content) in [("a.bin", "first"), ("a.bin.1", "second"), ("a.bin.2", "third")] {
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), content);
        }
        // Every name is taken: the search ends and the file received is still there.
        for n in 3..super::NAMES {
            std::fs::write(dir.join(format!("a.bin.{n}")), "").unwrap();
        }
        let refused = super::keep(&part, &dir, "a.bin").await.unwrap_err().to_string();
        assert!(refused.contains(&format!("kept as {}", part.display())), "{refused}");
        assert_eq!(std::fs::read_to_string(&part).unwrap(), "partial");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
