use crate::supervisor::{caught, panic_message};
use crate::{
    Adapter, Deframe, Deframed, Frame, FramingLayer, LinkState, NewRecord, PacketMeta, PeerInfo, Records, Result,
    Router, ShutdownToken, Status, KIND_DECODE_ERROR, KIND_DISCARDED, KIND_STATUS, KIND_UNKNOWN_PACKET,
};
use bytes::{Bytes, BytesMut};
use groundkit_dictionary::Dictionary;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Mutex};

/// Wait between connection attempts (LNK-6).
const RETRY: Duration = Duration::from_secs(1);
/// Longest wait before an adapter that failed to start is built again.
const RETRY_MAX: Duration = Duration::from_secs(30);
/// Room asked for before each read, so one read takes what the link has.
const READ_BUFFER: usize = 64 * 1024;
/// Longest a write may take before the send fails (docs/architecture.md, "Sending").
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bytes discarded on a connection that gave no packet yet, after which the framing is said to be suspect.
const NO_PACKET_WARNING: usize = 1024;
/// Bytes received on such a connection, discarded or not, after which it is said as well: a wrong framing may
/// also wait for the rest of a frame that is none.
const NOTHING_DECODED_WARNING: usize = 8 * 1024;
/// Said once, when a packet is not decoded on a connection that gave decoded ones.
const STALE_DICTIONARY: &str = "packets from the link could not be decoded with this dictionary, which is \
    probably not the one of this flight software: what they held is not shown (the counter \
    `kind.gk.decode_error` of the status counts them, the records `gk.decode_error` hold them)";

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum LinkError {
    #[error("link down")]
    Down,
    /// The GDS is stopping (`Link::stop`): nothing was written.
    #[error("the GDS is stopping: nothing is sent")]
    Stopping,
    /// A framing layer refused the packet (too large, for example): nothing was written.
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
    /// The write could not start within the time given (`write_packet_within`): nothing was written.
    #[error("not written to the link within {} s of the request", .0.as_secs_f64())]
    Late(Duration),
}

/// One framing layer of the active profile, built from its options.
pub type Layer = Arc<dyn FramingLayer>;

struct Shared {
    layers: Vec<Layer>,
    /// Send-direction state, innermost layer first.
    framers: std::sync::Mutex<Vec<Box<dyn Frame>>>,
    max_packet: Option<usize>,
    writer: Mutex<Option<Box<dyn crate::LinkWriter>>>,
    /// Set when the GDS stops: no write starts any more.
    stopping: std::sync::atomic::AtomicBool,
    enabled: watch::Sender<bool>,
    status: Status,
    raw_log: Option<RawLog>,
    /// Changed when a write fails: the read loop drops the connection and reconnects.
    reset: watch::Sender<u64>,
    /// Set by `start`; link state changes are published as `gk.status` records.
    records: OnceLock<Records>,
    write_timeout_ms: AtomicU64,
}

/// The raw log of the run (LNK-7): one line per chunk of bytes received or sent,
/// `<ground time> <recv|sent> <bytes in hexadecimal>`.
///
/// A thread of its own writes the lines: a file system that stalls holds a write for as long as it likes,
/// and the link task must not wait for it. `write` only queues; with `RawLog::QUEUED` bytes waiting, a line
/// is dropped and counted as not written.
pub(crate) struct RawLog {
    /// `None` once the log is ended: no line is taken any more.
    lines: std::sync::Mutex<Option<std::sync::mpsc::Sender<String>>>,
    state: Arc<RawLogState>,
    /// Closed by the thread when it has written all it was given.
    done: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

#[derive(Default)]
struct RawLogState {
    /// Bytes of the lines given and not yet written.
    queued: std::sync::atomic::AtomicUsize,
    unwritten: std::sync::Mutex<Unwritten>,
}

/// The lines the raw log did not take, said at most once per `Unwritten::EVERY`: a full disk
/// fails every line, many times a second.
#[derive(Default)]
struct Unwritten {
    said: Option<std::time::Instant>,
    lines: u64,
}

impl Unwritten {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(10);

    /// Counts a line not written; the number to report now, if it is time to.
    fn line(&mut self, now: std::time::Instant) -> Option<u64> {
        self.lines += 1;
        if self.said.is_some_and(|said| now.duration_since(said) < Self::EVERY) {
            return None;
        }
        self.said = Some(now);
        Some(std::mem::take(&mut self.lines))
    }

    /// A line was written; the number of lines not written and not yet reported, if any line was lost.
    fn written(&mut self) -> Option<u64> {
        self.said.take().map(|_| std::mem::take(&mut self.lines))
    }
}

impl RawLog {
    /// The most bytes of lines that wait for the file.
    const QUEUED: usize = 16 << 20;
    /// How long the end of the link waits for the lines still queued.
    const END: Duration = Duration::from_secs(2);

    pub(crate) fn new(file: impl std::io::Write + Send + 'static) -> std::io::Result<RawLog> {
        let (lines, queue) = std::sync::mpsc::channel::<String>();
        let (ended, done) = std::sync::mpsc::channel::<()>();
        let state = Arc::new(RawLogState::default());
        let shared = state.clone();
        std::thread::Builder::new().name("raw-log".into()).spawn(move || {
            // Dropped after the file: the log has ended once the file is closed.
            let _ended = ended;
            let mut file = file;
            for line in queue {
                let result = file.write_all(line.as_bytes());
                shared.queued.fetch_sub(line.len(), Ordering::SeqCst);
                let mut unwritten = shared.unwritten.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Err(e) => {
                        if let Some(lines) = unwritten.line(std::time::Instant::now()) {
                            tracing::warn!(error = %e, lines, "raw log not written");
                        }
                    }
                    // With lines still waiting, the next one may be dropped: it is not written again yet.
                    Ok(()) if shared.queued.load(Ordering::SeqCst) == 0 => {
                        if let Some(lines) = unwritten.written() {
                            tracing::warn!(lines, "raw log written again");
                        }
                    }
                    Ok(()) => {}
                }
            }
        })?;
        Ok(RawLog { lines: std::sync::Mutex::new(Some(lines)), state, done: std::sync::Mutex::new(done) })
    }

    /// Never waits for the file.
    pub(crate) fn write(&self, direction: &str, data: &[u8]) {
        let mut line = format!("{} {direction} ", crate::Timestamp::now().to_iso());
        for byte in data {
            line.push_str(&format!("{byte:02x}"));
        }
        line.push('\n');
        let length = line.len();
        let taken = self.state.queued.fetch_add(length, Ordering::SeqCst) + length <= Self::QUEUED
            && self
                .lines
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|lines| lines.send(line).is_ok());
        if !taken {
            self.state.queued.fetch_sub(length, Ordering::SeqCst);
            let mut unwritten = self.state.unwritten.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(lines) = unwritten.line(std::time::Instant::now()) {
                tracing::warn!(error = "the file takes no line: too many wait for it", lines, "raw log not written");
            }
        }
    }
}

impl RawLog {
    /// Takes no more line and waits, at most `END`, for the lines queued to be written. What is lost is said.
    /// It is called at the stop of the run, and not left to a drop: the process may end with the link still
    /// held by someone.
    fn end(&self) {
        if self.lines.lock().unwrap_or_else(|e| e.into_inner()).take().is_none() {
            return;
        }
        let done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        let held = done.recv_timeout(Self::END) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        let bytes = self.state.queued.load(Ordering::SeqCst);
        let lines = self.state.unwritten.lock().unwrap_or_else(|e| e.into_inner()).lines;
        if lines > 0 {
            tracing::warn!(lines, "raw log not written");
        }
        if held {
            tracing::warn!(bytes, "raw log not written: the file did not take the last lines");
        }
    }
}

impl Drop for RawLog {
    fn drop(&mut self) {
        self.end();
    }
}

/// What the layers say of their limit (`FramingLayer::limit`), outermost first.
pub fn packet_limit(layers: &[Layer]) -> Option<String> {
    let said: Vec<String> = layers.iter().filter_map(|layer| layer.limit()).collect();
    (!said.is_empty()).then(|| said.join("; "))
}

/// The largest packet `layers` (outermost first) frame, found by framing packets of zeros with framers of
/// their own, so the limit is the one the framers apply. `None`: no limit below 1 MiB, or none found.
pub fn max_packet(layers: &[Layer]) -> Option<usize> {
    let framed = |length: usize| {
        let mut data = BytesMut::zeroed(length);
        layers.iter().rev().all(|layer| {
            let mut out = BytesMut::new();
            let framed = layer.trial_framer().frame(&data, &PacketMeta::default(), &mut out).is_ok();
            data = out;
            framed
        })
    };
    let (mut fits, mut over) = (16, 1 << 20);
    if !framed(fits) || framed(over) {
        return None;
    }
    while over - fits > 1 {
        let middle = (fits + over) / 2;
        match framed(middle) {
            true => fits = middle,
            false => over = middle,
        }
    }
    Some(fits)
}

/// A write that has begun. Unless it ended well, part of a frame may be on the link and the connection
/// cannot be used again: it is dropped when this is, also when the caller gave the write up part-way.
struct Begun<'a> {
    link: &'a Link,
    slot: &'a mut Option<Box<dyn crate::LinkWriter>>,
    failure: Option<String>,
}

impl Drop for Begun<'_> {
    fn drop(&mut self) {
        let Some(failure) = self.failure.take() else { return };
        *self.slot = None;
        tracing::warn!(error = %failure, "link write failed; the connection is dropped");
        self.link.set_state(LinkState::Disconnected, None, Some(failure));
        self.link.0.reset.send_modify(|n| *n += 1);
    }
}

/// The flight link: one adapter and the framing profile. Cheap to clone.
#[derive(Clone)]
pub struct Link(Arc<Shared>);

impl Link {
    /// A link that is down until `start`. `layers` are outermost (nearest the link) first.
    pub fn new(layers: Vec<Layer>, status: Status) -> Link {
        Self::with_raw_log(layers, status, None)
    }

    /// A link that also writes every chunk received and sent to `raw_log` (LNK-7).
    pub fn with_raw_log(layers: Vec<Layer>, status: Status, raw_log: Option<std::fs::File>) -> Link {
        let raw_log = raw_log.and_then(|file| {
            RawLog::new(file)
                .inspect_err(|e| tracing::warn!(error = %e, "raw log not written: no thread to write it"))
                .ok()
        });
        Self::with(layers, status, raw_log)
    }

    pub(crate) fn with(layers: Vec<Layer>, status: Status, raw_log: Option<RawLog>) -> Link {
        let framers = layers.iter().rev().map(|layer| layer.framer()).collect();
        let max_packet = max_packet(&layers);
        status.set_link(LinkState::Disconnected, None);
        Link(Arc::new(Shared {
            layers,
            max_packet,
            framers: std::sync::Mutex::new(framers),
            writer: Mutex::new(None),
            stopping: Default::default(),
            enabled: watch::channel(true).0,
            status,
            raw_log,
            reset: watch::channel(0).0,
            records: OnceLock::new(),
            write_timeout_ms: AtomicU64::new(WRITE_TIMEOUT.as_millis() as u64),
        }))
    }

    /// Ends the raw log: the lines queued are written, unless the file holds them longer than 2 s. It waits
    /// for the file: not to be called on a thread of the runtime.
    pub fn end_raw_log(&self) {
        if let Some(log) = &self.0.raw_log {
            log.end();
        }
    }

    /// The largest packet the framing layers carry (`max_packet`).
    pub fn max_packet(&self) -> Option<usize> {
        self.0.max_packet
    }

    /// What sets `max_packet`, as the layers say it.
    pub fn packet_limit(&self) -> Option<String> {
        packet_limit(&self.0.layers)
    }

    /// Change how long a write may take (5 s unless set).
    pub fn set_write_timeout(&self, limit: Duration) {
        self.0.write_timeout_ms.store(limit.as_millis() as u64, Ordering::SeqCst);
    }

    /// Set the link state in the status and, when it changed, publish it (`gk.status`).
    fn set_state(&self, state: LinkState, peer: Option<String>, error: Option<String>) {
        if !self.0.status.set_link_state(state, peer.clone(), error.clone()) {
            return;
        }
        if let Some(records) = self.0.records.get() {
            let body = json!({"link": state.as_str(), "peer": peer, "error": error});
            // Fails only when the pipeline is stopped.
            let _ = records.publish_uplink(NewRecord::new(KIND_STATUS, body));
        }
    }

    /// Disable or enable the link (LNK-22). Disabled: the adapter is closed and not retried.
    pub fn set_enabled(&self, enabled: bool) {
        // Only a change is told: enabling a link that is enabled would close its connection.
        self.0.enabled.send_if_modified(|current| std::mem::replace(current, enabled) != enabled);
    }

    /// The GDS stops and takes no more records: from now on a write is refused with `LinkError::Stopping` before a byte is written,
    /// since the record of what is sent would no longer be kept.
    pub fn stop(&self) {
        self.0.stopping.store(true, Ordering::SeqCst);
    }

    /// Wait for the write that holds the link, if any, and close the connection.
    pub(crate) async fn close(&self) {
        *self.0.writer.lock().await = None;
    }

    /// Frame a packet and write it. Returns the bytes written to the link.
    pub async fn write_packet(&self, packet: &[u8], meta: &PacketMeta) -> Result<Bytes, LinkError> {
        self.write_then(packet, meta, None, |written| written).await
    }

    /// As `write_packet`, for a packet that must not go out late: when the write cannot start within
    /// `within` of `since` (another write holds the link, the process was stopped meanwhile), nothing is
    /// written and the error is `LinkError::Late`. A write that started is bounded as any other.
    pub async fn write_packet_within(
        &self,
        packet: &[u8],
        meta: &PacketMeta,
        since: Instant,
        within: Duration,
    ) -> Result<Bytes, LinkError> {
        self.write_then(packet, meta, Some((since, within)), |written| written).await
    }

    /// As `write_packet`, or `write_packet_within` with `(since, within)`, and call `then` with the result
    /// before the next write can start: what `then` publishes is in the order of the bytes on the link.
    pub async fn write_then<T>(
        &self,
        packet: &[u8],
        meta: &PacketMeta,
        deadline: Option<(Instant, Duration)>,
        then: impl FnOnce(Result<Bytes, LinkError>) -> T,
    ) -> T {
        let mut slot = match deadline {
            None => self.0.writer.lock().await,
            Some((since, within)) => {
                let at = since + within;
                let slot = tokio::time::timeout_at(at.into(), self.0.writer.lock()).await;
                // Asked again: a process stopped while it waited finds the link free and the time over.
                match slot {
                    Ok(slot) if Instant::now() < at => slot,
                    _ => return then(Err(LinkError::Late(within))),
                }
            }
        };
        let written = self.write(&mut slot, packet, meta).await;
        then(written)
    }

    async fn write(
        &self,
        slot: &mut Option<Box<dyn crate::LinkWriter>>,
        packet: &[u8],
        meta: &PacketMeta,
    ) -> Result<Bytes, LinkError> {
        if self.0.stopping.load(Ordering::SeqCst) {
            return Err(LinkError::Stopping);
        }
        if slot.is_none() {
            return Err(LinkError::Down);
        }
        let mut data = BytesMut::from(packet);
        {
            let mut framers = self.0.framers.lock().unwrap_or_else(|e| e.into_inner());
            for framer in framers.iter_mut() {
                let mut out = BytesMut::new();
                framer.frame(&data, meta, &mut out).map_err(|e| LinkError::Invalid(e.to_string()))?;
                data = out;
            }
        }
        let limit = Duration::from_millis(self.0.write_timeout_ms.load(Ordering::SeqCst));
        let mut begun = Begun { link: self, slot, failure: Some("write abandoned".to_string()) };
        let failure = match begun.slot.as_mut() {
            Some(writer) => match tokio::time::timeout(limit, writer.write(&data)).await {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(format!("write failed: {e}")),
                Err(_) => Some("write timed out".to_string()),
            },
            None => {
                begun.failure = None;
                return Err(LinkError::Down);
            }
        };
        begun.failure = failure.clone();
        match failure {
            Some(failure) => Err(LinkError::Failed(failure)),
            None => {
                if let Some(log) = &self.0.raw_log {
                    log.write("sent", &data);
                }
                Ok(data.freeze())
            }
        }
    }

    /// Start the link task for the adapter of `plugin`. The adapter is rebuilt and
    /// restarted if its task panics or its factory fails (MNT-7), after 1 s, then 2 s,
    /// up to 30 s; the fault is reported once per distinct message.
    pub fn start(
        &self,
        plugin: &str,
        mut make_adapter: impl FnMut() -> Result<Box<dyn Adapter>> + Send + 'static,
        router: Arc<Router>,
        records: Records,
        dict: Arc<Dictionary>,
        mut shutdown: ShutdownToken,
    ) -> tokio::task::JoinHandle<()> {
        let link = self.clone();
        let plugin = plugin.to_string();
        let _ = self.0.records.set(records.clone());
        tokio::spawn(async move {
            let mut wait = RETRY;
            let mut reported: Option<String> = None;
            while !shutdown.is_cancelled() {
                let fault = match make_adapter() {
                    Ok(adapter) => {
                        let downlink = Downlink {
                            link: link.clone(),
                            router: router.clone(),
                            records: records.clone(),
                            dict: dict.clone(),
                        };
                        match caught(downlink.run(adapter, shutdown.clone())).await {
                            Ok(()) => return,
                            Err(panic) => panic,
                        }
                    }
                    Err(e) => e.to_string(),
                };
                *link.0.writer.lock().await = None;
                link.set_state(LinkState::Disconnected, None, Some(fault.clone()));
                if reported.as_ref() != Some(&fault) {
                    // Caught as well: this loop is what connects again, nothing may end it.
                    let _ = caught(crate::report_fault(&records, &link.0.status, &plugin, &fault)).await;
                    reported = Some(fault);
                }
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = shutdown.cancelled() => {}
                }
                wait = (wait * 2).min(RETRY_MAX);
            }
        })
    }
}

/// The receive direction: read, deframe, route, publish.
struct Downlink {
    link: Link,
    router: Arc<Router>,
    records: Records,
    dict: Arc<Dictionary>,
}

impl Downlink {
    async fn run(self, mut adapter: Box<dyn Adapter>, mut shutdown: ShutdownToken) {
        let shared = &self.link.0;
        let mut enabled = shared.enabled.subscribe();
        let mut last_error: Option<String> = None;
        loop {
            if !*enabled.borrow_and_update() {
                self.link.set_state(LinkState::Disabled, None, None);
                tokio::select! {
                    _ = enabled.changed() => continue,
                    _ = shutdown.cancelled() => return,
                }
            }
            // Enabled again: waiting for a connection, as at the start.
            if shared.status.link() == LinkState::Disabled {
                self.link.set_state(LinkState::Disconnected, None, None);
            }
            let connected = tokio::select! {
                c = adapter.connect() => c,
                _ = enabled.changed() => continue,
                _ = shutdown.cancelled() => return,
            };
            match connected {
                Ok((mut reader, writer, peer)) => {
                    let mut reset = shared.reset.subscribe();
                    *shared.writer.lock().await = Some(writer);
                    last_error = None;
                    self.link.set_state(LinkState::Connected, Some(peer.address.clone()), None);
                    tracing::info!("link connected: {}", peer.address);
                    let mut chain = Chain::new(&shared.layers, &peer);
                    let mut buf = BytesMut::new();
                    // Bytes discarded and received since the connection while no packet was decoded.
                    let mut undecoded = Some((0, 0));
                    loop {
                        // `split` below leaves no room: without this a read gets 64 bytes.
                        buf.reserve(READ_BUFFER);
                        let read = tokio::select! {
                            r = reader.read(&mut buf) => r,
                            _ = enabled.changed() => break,
                            // A write failed and already set the state and its reason.
                            _ = reset.changed() => break,
                            _ = shutdown.cancelled() => return,
                        };
                        match read {
                            Ok(n) if n > 0 => {
                                shared.status.received(n as u64);
                                shared.status.count("link_reads", 1);
                                let chunk = buf.split();
                                if let Some(log) = &shared.raw_log {
                                    log.write("recv", &chunk);
                                }
                                chain.input(0).extend_from_slice(&chunk);
                                let (decoded, discarded, failed) =
                                    self.publish(chain.run(peer.message_boundaries)).await;
                                undecoded = match undecoded {
                                    Some((lost, received)) if decoded == 0 => Some((lost + discarded, received + n)),
                                    _ => None,
                                };
                                // Discarded bytes are of the framing; packets that came out of it and were
                                // not decoded may as well be of another dictionary.
                                let framing = "the flight software probably does not frame as --framing says";
                                let suspect = undecoded.and_then(|(lost, received)| match () {
                                    () if lost >= NO_PACKET_WARNING => Some((NO_PACKET_WARNING, "")),
                                    () if received >= NOTHING_DECODED_WARNING => {
                                        Some((NOTHING_DECODED_WARNING, ", or the dictionary is not its own"))
                                    }
                                    () => None,
                                });
                                if let Some((bytes, or_dictionary)) = suspect {
                                    undecoded = None;
                                    let warning = format!(
                                        "the first {bytes} bytes received from the link hold no packet the GDS decodes: \
                                         {framing}{or_dictionary} (`fprime-gk check` prints the profile)"
                                    );
                                    tracing::warn!("{warning}");
                                    shared.status.warn(&warning);
                                }
                                // A packet not decoded once another was, or once the warning above was said: the dictionary.
                                if failed > 0 && undecoded.is_none() && shared.status.warn(STALE_DICTIONARY) {
                                    tracing::warn!("{STALE_DICTIONARY}");
                                }
                            }
                            Ok(_) => break,
                            Err(e) => {
                                tracing::warn!(error = %e, "link read failed");
                                break;
                            }
                        }
                    }
                    self.publish(chain.end()).await;
                    *shared.writer.lock().await = None;
                    if shared.status.link() == LinkState::Connected {
                        self.link.set_state(LinkState::Disconnected, None, None);
                        tracing::info!("link disconnected");
                    }
                }
                Err(e) => {
                    // Said once per distinct error, not once per attempt.
                    let error = e.to_string();
                    if last_error.as_ref() != Some(&error) {
                        tracing::warn!(error = %error, "link not connected; retrying every second");
                    }
                    self.link.set_state(LinkState::Disconnected, None, Some(error.clone()));
                    last_error = Some(error);
                }
            }
            if *enabled.borrow() {
                tokio::select! {
                    _ = tokio::time::sleep(RETRY) => {}
                    _ = enabled.changed() => {}
                    _ = shutdown.cancelled() => return,
                }
            }
        }
    }

    /// Returns the packets of `items` that a decoder decoded, the discarded bytes among `items`, and the
    /// packets a decoder failed on.
    async fn publish(&self, items: Vec<Deframed>) -> (usize, usize, usize) {
        let status = &self.link.0.status;
        let (mut decoded, mut discarded, mut failed) = (0, 0, 0);
        for item in items {
            let records = match item {
                Deframed::Packet { bytes, meta } => {
                    status.count("packets_received", 1);
                    let records = self.router.route(&bytes, &meta, &self.dict);
                    let problem = |r: &NewRecord| [KIND_UNKNOWN_PACKET, KIND_DECODE_ERROR].contains(&r.kind.as_str());
                    // A decoder that gives no record decoded the packet.
                    decoded += usize::from(records.is_empty() || !records.iter().all(problem));
                    failed += usize::from(records.iter().any(|r| r.kind == KIND_DECODE_ERROR));
                    records
                }
                Deframed::Discarded { bytes, reason } => {
                    status.count("bytes_discarded", bytes.len() as u64);
                    discarded += bytes.len();
                    vec![NewRecord { raw: bytes, ..NewRecord::new(KIND_DISCARDED, json!({"reason": reason})) }]
                }
            };
            for record in records {
                if let Err(e) = self.records.publish(record).await {
                    tracing::error!(error = %e, "record not published");
                }
            }
        }
        (decoded, discarded, failed)
    }
}

/// The deframers of the profile, each with its own input buffer. Packets of one layer
/// are the input of the next; the last layer's packets go to the router.
struct Chain<'a> {
    layers: &'a [Layer],
    peer: &'a PeerInfo,
    deframers: Vec<Box<dyn Deframe>>,
    inputs: Vec<BytesMut>,
}

impl<'a> Chain<'a> {
    fn new(layers: &'a [Layer], peer: &'a PeerInfo) -> Self {
        Chain {
            layers,
            peer,
            deframers: layers.iter().map(|layer| layer.deframer(peer)).collect(),
            // Without a layer the one buffer holds what was read.
            inputs: vec![BytesMut::new(); layers.len().max(1)],
        }
    }

    fn input(&mut self, level: usize) -> &mut BytesMut {
        &mut self.inputs[level]
    }

    /// Deframe what the link delivered. With message boundaries, whatever the first
    /// layer leaves of the message is discarded so framing recovers at the next one.
    fn run(&mut self, message_boundaries: bool) -> Vec<Deframed> {
        let mut out = Vec::new();
        if self.layers.is_empty() {
            let bytes = self.inputs.first_mut().map(|b| b.split().freeze()).unwrap_or_default();
            out.push(Deframed::Packet { bytes, meta: PacketMeta::default() });
            return out;
        }
        self.level(0, &PacketMeta::default(), &mut out);
        if message_boundaries && !self.inputs[0].is_empty() {
            let bytes = self.inputs[0].split().freeze();
            out.push(Deframed::Discarded { bytes, reason: "incomplete frame in message".into() });
        }
        out
    }

    /// What the layers still hold of frames whose rest the connection will not deliver.
    fn end(&mut self) -> Vec<Deframed> {
        let waiting = self.inputs.iter_mut().filter(|input| !input.is_empty());
        let reason = "connection ended before the rest of the frame";
        waiting.map(|input| Deframed::Discarded { bytes: input.split().freeze(), reason: reason.into() }).collect()
    }

    fn level(&mut self, level: usize, outer: &PacketMeta, out: &mut Vec<Deframed>) {
        let mut produced = Vec::new();
        let deframer = &mut self.deframers[level];
        let input = &mut self.inputs[level];
        let result = catch_unwind(AssertUnwindSafe(|| deframer.deframe(input, &mut produced)));
        let failure = match result {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(format!("framing layer failed: {e}")),
            Err(panic) => Some(format!("framing layer panicked: {}", panic_message(&panic))),
        };
        if let Some(reason) = failure {
            // An error or a panic: drop the input and rebuild the layer (LNK-8).
            let bytes = input.split().freeze();
            out.push(Deframed::Discarded { bytes, reason });
            self.deframers[level] = self.layers[level].deframer(self.peer);
        }
        for item in produced {
            match item {
                Deframed::Packet { bytes, meta } => {
                    let mut merged = outer.clone();
                    merged.extend(meta);
                    if level + 1 == self.layers.len() {
                        out.push(Deframed::Packet { bytes, meta: merged });
                    } else {
                        self.inputs[level + 1].extend_from_slice(&bytes);
                        self.level(level + 1, &merged, out);
                    }
                }
                discarded => out.push(discarded),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RawLog, Unwritten};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// A file whose write waits until it is let through, as on a file system that stalls.
    struct Stalled {
        let_through: mpsc::Receiver<()>,
        written: mpsc::Sender<String>,
    }

    impl std::io::Write for Stalled {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            let _ = self.let_through.recv();
            let _ = self.written.send(String::from_utf8_lossy(data).into_owned());
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_raw_log_that_stalls_holds_no_one_and_drops_what_it_cannot_queue() {
        let (let_through, stalled) = mpsc::channel();
        let (written, lines) = mpsc::channel();
        let log = RawLog::new(Stalled { let_through: stalled, written }).unwrap();
        // The writes of the link task, on a thread: before, the first one waited for the file.
        let (returned, writes) = mpsc::channel();
        let chunk = vec![0xab_u8; 1 << 20];
        std::thread::spawn(move || {
            log.write("recv", &[1, 2]);
            log.write("sent", &[3]);
            // 2 MiB of line each: the queue of 16 MiB takes 7 of them (the first line may still be in it).
            for _ in 0..12 {
                log.write("recv", &chunk);
            }
            returned.send(log).unwrap();
        });
        let log = writes.recv_timeout(Duration::from_secs(30)).expect("a write waited for the file");
        assert!(log.state.queued.load(std::sync::atomic::Ordering::SeqCst) <= RawLog::QUEUED);
        let dropped = log.state.unwritten.lock().unwrap().lines;
        // The first of them was said and is not counted any more.
        assert!((3..=5).contains(&dropped), "{dropped}");

        // The file takes writes again: what was queued is written, in order, and the end waits for it. The
        // log is ended as the stop of a run does it, and not by its drop: the link may outlive the run.
        drop(let_through);
        log.end();
        let lines: Vec<String> = lines.try_iter().collect();
        assert!(lines[0].ends_with(" recv 0102\n") && lines[1].ends_with(" sent 03\n"), "{:?}", &lines[..2]);
        assert_eq!(lines.len() as u64, 2 + 12 - dropped - 1);
        // A line given after the end is not written, and is said.
        assert_eq!(log.state.unwritten.lock().unwrap().said, None);
        log.write("recv", &[4]);
        assert!(log.state.unwritten.lock().unwrap().said.is_some());
        assert_eq!(log.state.queued.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A file slower than the link: lines are written between the lines dropped. The warning keeps its
    /// period, and `written again` waits for the queue to be empty.
    #[test]
    fn a_line_written_with_others_waiting_does_not_start_the_warnings_again() {
        let (let_through, stalled) = mpsc::channel();
        let (written, lines) = mpsc::channel();
        let log = RawLog::new(Stalled { let_through: stalled, written }).unwrap();
        let chunk = vec![0xab_u8; 1 << 20];
        for _ in 0..12 {
            log.write("recv", &chunk);
        }
        let said = log.state.unwritten.lock().unwrap().said.expect("lines were dropped");
        // One line gets through; others still wait.
        let_through.send(()).unwrap();
        lines.recv_timeout(Duration::from_secs(30)).unwrap();
        let_through.send(()).unwrap();
        lines.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(log.state.queued.load(std::sync::atomic::Ordering::SeqCst) > 0);
        assert_eq!(log.state.unwritten.lock().unwrap().said, Some(said));
        // The queue empties: the period ends, for `written again`.
        drop(let_through);
        log.end();
        assert_eq!(log.state.unwritten.lock().unwrap().said, None);
    }

    #[test]
    fn lines_the_raw_log_did_not_take_are_said_once_per_period_with_their_number() {
        let mut unwritten = Unwritten::default();
        let start = Instant::now();
        // 20 lines a second for 25 s, as on a full disk.
        let said: Vec<(u64, u64)> = (0..500)
            .filter_map(|n| unwritten.line(start + Duration::from_millis(50 * n)).map(|lines| (n, lines)))
            .collect();
        assert_eq!(said, [(0, 1), (200, 200), (400, 200)]);
        // The first line written says the lines lost since the last warning, once.
        assert_eq!(unwritten.written(), Some(99));
        assert_eq!(unwritten.written(), None);
        assert_eq!(unwritten.line(start + Duration::from_secs(26)), Some(1));
    }
}
