//! F Prime file uplink and downlink (FIL-1..5, FIL-11).
//!
//! Downlink: the decoder turns each file packet into a transient `fprime.file.packet`
//! record; the downlink handler writes the data to a file under `<directory>/downlink`
//! and publishes `fprime.file.downlink` progress records and `fprime.file.problem`
//! records. Uplink: a handler owns the queue, sends file packets with
//! `Uplink::send_packet` and publishes `fprime.file.uplink` progress records. File
//! content is in files only, never in a stored record.
//!
//! With the option `protocol = cfdp` the same queue, records, routes and files are carried by CFDP
//! class 1 PDUs instead of F Prime file packets: see `cfdp`.

pub mod cfdp;
mod cli;
mod downlink;
pub mod packet;
mod routes;
mod uplink;

use groundkit_core::bytes::Bytes;
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{
    Context, DecodeError, Decoder, Dictionary, Error, FieldSpec, FieldType, KindSpec, Manifest, NewRecord, OptionSpec,
    PacketMatch, PacketMeta, PacketType, Plugin, PluginConfig, Registry, Result, UiBundle,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;

/// One file packet from the flight software; `raw` is the packet. Transient.
pub const KIND_PACKET: &str = "fprime.file.packet";
/// State and progress of one uplink; the entity is the uplink.
pub const KIND_UPLINK: &str = "fprime.file.uplink";
/// State and progress of one downlink; the entity is the downlink.
pub const KIND_DOWNLINK: &str = "fprime.file.downlink";
/// A file packet that does not fit the transfer in progress.
pub const KIND_PROBLEM: &str = "fprime.file.problem";

const NAME: &str = "files";

/// The directory, inside the downlink directory, of a downlinked file until it is whole and its
/// checksum agrees. A file of a transfer that failed or was canceled is removed, except one that is `INCOMPLETE`.
pub(crate) const PARTIAL: &str = ".partial";
/// What the name of a file in the downlink directory ends with when its transfer failed and packets of it were lost.
pub(crate) const INCOMPLETE: &str = ".incomplete";

/// `directory`: where the files are kept when the option `directory` is not given;
/// `None` is `files` in the log directory of the run.
#[derive(Debug, Clone, Default)]
pub struct FilesPlugin {
    pub directory: Option<PathBuf>,
}

/// The options of the plugin, read where they are used.
#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub directory: Option<PathBuf>,
    pub chunk: usize,
    pub cooldown: Duration,
    pub timeout: Duration,
    pub max_upload: usize,
    /// How long after the last packet of an uplink the answer of the flight software is waited for.
    pub confirm: Duration,
    /// `protocol = cfdp`: the entity ids. `None`: F Prime file packets.
    pub cfdp: Option<cfdp::Entities>,
}

/// Seconds between two uplink packets when none are given: `Ref` queues ten packets, so half a second of them.
pub const COOLDOWN: f64 = 0.05;
/// The longest time between two uplink packets, for the option, an upload request and the page.
pub const MAX_COOLDOWN: f64 = 60.0;

/// The time between two uplink packets from a number of seconds, or what is wrong with it under the name `option`.
pub fn cooldown(option: &str, seconds: f64) -> Result<Duration> {
    match groundkit_core::options::seconds(option, seconds) {
        Ok(duration) if seconds <= MAX_COOLDOWN => Ok(duration),
        _ => Err(Error::Config(format!("{option}: {seconds} is not between 0 and {MAX_COOLDOWN} seconds"))),
    }
}

impl Options {
    fn read(config: &PluginConfig, default_directory: &Option<PathBuf>) -> Result<Options> {
        let directory = config.get("directory").map(PathBuf::from).or_else(|| default_directory.clone());
        if let Some(text) = config.get("directory") {
            groundkit_core::options::check_directory("directory", &text)?;
        }
        let entity = |name: &str, default| Ok::<u32, Error>(config.parse_optional(name)?.unwrap_or(default));
        // The defaults are those of `Svc.Ccsds.CfdpManager`: `FileInDefaultDestEntityId`, `LocalEid` and,
        // for the chunk size, `OutgoingFileChunkSize`.
        let entities =
            cfdp::Entities { ground: entity("cfdp-ground-entity", 100)?, flight: entity("cfdp-flight-entity", 42)? };
        let cfdp = match config.get("protocol").as_deref() {
            None | Some("fprime") => None,
            Some("cfdp") => Some(entities),
            Some(other) => return Err(Error::Config(format!("protocol: fprime or cfdp, not \"{other}\""))),
        };
        let chunk = config.parse_optional::<u16>("chunk-size")?.unwrap_or(if cfdp.is_some() { 981 } else { 256 });
        if chunk == 0 {
            return Err(Error::Config("chunk-size: a whole number between 1 and 65535".into()));
        }
        // The file packet carries the size in 32 bits.
        let max_upload = config.parse_optional::<u32>("max-upload-bytes")?.unwrap_or(64 * 1024 * 1024);
        let seconds = |name: &str, default: f64| {
            groundkit_core::options::seconds(name, config.parse_optional(name)?.unwrap_or(default))
        };
        let timeout = seconds("timeout", 20.0)?;
        if timeout.is_zero() {
            // Every transfer would fail at once.
            return Err(Error::Config("timeout: more than 0 seconds".into()));
        }
        let confirm = seconds("confirm", if cfdp.is_some() { uplink::CFDP_CONFIRM } else { uplink::CONFIRM })?;
        Ok(Options {
            directory,
            confirm,
            chunk: usize::from(chunk),
            cooldown: cooldown("cooldown", config.parse_optional("cooldown")?.unwrap_or(COOLDOWN))?,
            timeout,
            max_upload: max_upload as usize,
            cfdp,
        })
    }

    /// Without a directory of their own, the files of a run are kept with its logs: `<run>/files`. A GDS
    /// that replays a stored run reads them beside its database, where that run kept them.
    pub fn in_run(&mut self, ctx: &Context) {
        if self.directory.is_none() {
            self.directory = ctx.run_dir.as_ref().or(ctx.stored_dir.as_ref()).map(|run| run.join("files"));
        }
    }

    pub fn uplink_dir(&self) -> Result<PathBuf, String> {
        self.place("uplink")
    }

    pub fn downlink_dir(&self) -> Result<PathBuf, String> {
        self.place("downlink")
    }

    /// A GDS without a log directory and without the option `directory` has no place for files: a
    /// directory any user of the machine can prepare, like one in the temporary directory, is not used.
    fn place(&self, kind: &str) -> Result<PathBuf, String> {
        let directory = self.directory.as_ref().ok_or("no directory for files: give --logs or --files-directory")?;
        Ok(directory.join(kind))
    }
}

/// Create `path` for writing. A file or a link that is there is never written through.
pub(crate) async fn create_new(path: &Path) -> std::io::Result<tokio::fs::File> {
    if let Some(directory) = path.parent() {
        tokio::fs::create_dir_all(directory).await?;
    }
    tokio::fs::File::options().read(true).write(true).create_new(true).open(path).await
}

/// The state of a transfer, as the routes and the records write it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferState {
    Queued,
    Transferring,
    /// The flight software confirmed the file (uplink), or the checksum agrees (downlink).
    Finished,
    /// Uplink only: every packet is sent and nothing says the file arrived.
    Sent,
    Failed,
    Canceled,
    /// Uplink only: taken out of the queue before it was sent.
    Removed,
}

impl TransferState {
    /// Every state: what `from_str` reads. The test beside the code fails when one is missing here.
    const ALL: [TransferState; 7] = {
        use TransferState::*;
        [Queued, Transferring, Finished, Sent, Failed, Canceled, Removed]
    };

    pub fn as_str(self) -> &'static str {
        match self {
            TransferState::Queued => "queued",
            TransferState::Transferring => "transferring",
            TransferState::Finished => "finished",
            TransferState::Sent => "sent",
            TransferState::Failed => "failed",
            TransferState::Canceled => "canceled",
            TransferState::Removed => "removed",
        }
    }
}

impl std::str::FromStr for TransferState {
    type Err = ();

    fn from_str(text: &str) -> Result<TransferState, ()> {
        TransferState::ALL.into_iter().find(|state| state.as_str() == text).ok_or(())
    }
}

/// The base name of a name received from the flight software or an API client (FIL-3):
/// what follows the last `/` or `\`. A name that is empty, `.`, `..` or holds a control
/// character is rejected.
pub fn base_name(name: &str) -> Result<&str, String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    if base.is_empty() || base == "." || base == ".." || base.chars().any(char::is_control) {
        return Err(format!("\"{}\" is not a usable file name", name.escape_default()));
    }
    Ok(base)
}

/// The name of an uploaded file: what follows the last `/` of the name given. A `\\` is a character of
/// the name, as on the machines the GDS runs on. The name is used on the spacecraft only (the copy on the
/// GDS host is named by the transfer), so a control character is refused where it is sent, by
/// `flight_path` of the destination and of the source, not here. Refused: empty, `.`, `..`, a NUL.
pub fn upload_name(name: &str) -> Result<&str, String> {
    let base = name.rsplit('/').next().unwrap_or_default();
    if matches!(base, "" | "." | "..") || base.contains('\0') {
        return Err(format!("\"{}\" is not a usable file name", name.escape_default()));
    }
    Ok(base)
}

/// A source path without an empty part or a `.` part.
pub fn source_path(text: &str) -> String {
    let parts: Vec<&str> = text.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    format!("{}{}", if text.starts_with('/') { "/" } else { "" }, parts.join("/"))
}

/// A path sent to the flight software in a start packet (`what` is `destination` or `source`), as the
/// operator gave it: nothing is renamed or cut. Refused: an empty path, one longer than the 255 bytes the
/// one length byte of the packet can state (`Fw/FilePacket/FilePacket.hpp`), a control character (NUL
/// included), and a last part that is empty, `.` or `..`.
pub fn flight_path(what: &str, path: &str) -> Result<(), String> {
    let last = path.rsplit('/').next().unwrap_or_default();
    let problem = if path.is_empty() {
        "is empty".to_string()
    } else if path.len() > 255 {
        format!("is {} bytes long in UTF-8; the file packet carries at most 255", path.len())
    } else if path.chars().any(|c| c < ' ' || c == '\x7f') {
        "holds a control character".to_string()
    } else if matches!(last, "" | "." | "..") {
        format!("names no file (it ends in \"{last}\")")
    } else {
        return Ok(());
    };
    Err(format!("the {what} path {problem}"))
}

/// A notice for a path with characters outside ASCII: it is sent as given, in UTF-8.
pub fn flight_path_notice(path: &str) -> Option<String> {
    (!path.is_ascii()).then(|| {
        format!("\"{path}\" holds characters outside ASCII; it is sent as given, in UTF-8, and the file system of the spacecraft may refuse it")
    })
}

/// The path on the spacecraft of an uplinked file: a destination is sent as given; without one the name is
/// joined to the directory given (an empty directory sends the name alone, `.` sends `./name`). Without
/// either the upload is refused: nothing is sent to a place the operator did not name.
pub fn uplink_destination(destination: Option<&str>, directory: Option<&str>, name: &str) -> Result<String, String> {
    match (destination.filter(|d| !d.is_empty()), directory) {
        (Some(destination), _) => Ok(destination.to_string()),
        (None, None) => Err(format!("no destination on the spacecraft is given for {name}")),
        (None, Some("")) => Ok(name.to_string()),
        (None, Some(directory)) if directory.ends_with('/') => Ok(format!("{directory}{name}")),
        (None, Some(directory)) => Ok(format!("{directory}/{name}")),
    }
}

/// The name on the ground of a file the flight software names `destination` (FIL-3):
/// every `/` and `\` becomes `_`, so that two files of two
/// directories of the spacecraft keep two names and the result is one path component.
/// A leading `./` or `/` is left out first and a name that would still start with a dot takes a `_` before
/// it: a file whose name starts with a dot is hidden.
pub fn downlink_name(destination: &str) -> Result<String, String> {
    let mut path = destination;
    while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix('/')) {
        path = rest;
    }
    let name = path.replace(['/', '\\'], "_");
    let hidden = if base_name(&name)?.starts_with('.') { "_" } else { "" };
    Ok(format!("{hidden}{name}"))
}

/// The path of `name` inside `directory`; `name` is reduced to its base name first, and
/// the result is checked again to be directly inside `directory` (FIL-3).
pub fn path_inside(directory: &Path, name: &str) -> Result<PathBuf, String> {
    let path = directory.join(base_name(name)?);
    if path.parent() != Some(directory) || path.file_name().is_none() {
        return Err(format!("\"{}\" is outside the storage directory", name.escape_default()));
    }
    Ok(path)
}

/// One uplink or downlink, as the routes and the records show it.
#[derive(Debug, Clone)]
pub(crate) struct Transfer {
    /// The entity of its records.
    pub id: String,
    /// Base name of the file on the ground.
    pub name: String,
    /// Path on the spacecraft.
    pub source: String,
    pub destination: String,
    pub size: u64,
    /// Bytes sent (uplink) or received (downlink).
    pub done: u64,
    pub state: TransferState,
    pub reason: Option<String>,
    pub problems: u64,
    /// Downlink of F Prime file packets only: the transfer ended without packets its sequence indices tell of.
    pub lost: bool,
    /// Uplink only: the operator asked to cancel it.
    pub cancel: bool,
    /// Ground time when the first packet was sent or received, and when the transfer ended.
    pub started: Option<String>,
    pub ended: Option<String>,
    /// Uplink only: the data packets to send, numbered from 1 (`Select Packets` of the page);
    /// every packet of the file when absent.
    pub packets: Option<Vec<u64>>,
    /// Uplink only: bytes of file data per packet and time between two packets of this file, when the
    /// request gave them (`--file-uplink-chunk-size`, `--file-uplink-cooldown`); the options of the plugin otherwise.
    pub chunk: Option<usize>,
    pub cooldown: Option<Duration>,
}

impl Transfer {
    /// A transfer that has moved no byte yet.
    pub fn new(id: String, state: TransferState) -> Transfer {
        Transfer {
            id,
            name: String::new(),
            source: String::new(),
            destination: String::new(),
            size: 0,
            done: 0,
            state,
            reason: None,
            problems: 0,
            lost: false,
            cancel: false,
            started: None,
            ended: None,
            packets: None,
            chunk: None,
            cooldown: None,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "source": self.source, "destination": self.destination,
            "size": self.size, "done": self.done, "state": self.state.as_str(), "reason": self.reason,
            "problems": self.problems, "started": self.started, "ended": self.ended,
            "packets": self.packets.clone().unwrap_or_default(),
            "notice": flight_path_notice(&self.destination),
        })
    }

    pub fn record(&self, kind: &str) -> NewRecord {
        NewRecord { entity: Some(self.id.clone()), ..NewRecord::new(kind, self.to_json()) }
    }

    /// The ground time of now, as the record API writes one.
    pub fn now() -> Option<String> {
        Some(groundkit_core::Timestamp::now().to_iso())
    }

    pub fn ended(&self) -> bool {
        !matches!(self.state, TransferState::Queued | TransferState::Transferring)
    }
}

/// Transfers kept for the lists of the routes; the oldest ended ones are dropped.
const KEPT: usize = 500;

/// The uplinks that have not ended, at most: a queue is paused for as long as the link is down, and
/// each of its files is a copy in the directory that may hold the records as well.
pub(crate) const MAX_QUEUED_FILES: usize = 100;
/// The bytes of those uplinks, at most; one file of `max-upload-bytes` is always accepted.
pub(crate) const MAX_QUEUED_BYTES: u64 = 1 << 30;

#[derive(Default)]
pub(crate) struct State {
    pub next_id: u64,
    /// FIL-4: true until an operator resumes with the link connected.
    pub paused: bool,
    pub uplinks: Vec<Transfer>,
    /// The bytes of the uploads whose content is arriving: they count as bytes of the queue.
    pub staging: u64,
    /// The uplink handler has stopped: nothing sends a file that would join the queue now.
    pub stopped: bool,
    pub downlinks: Vec<Transfer>,
}

impl State {
    /// Why `size` more bytes do not join the queue and the uploads that are arriving, when it is full.
    pub fn full(&self, size: u64, max_upload: usize) -> Option<String> {
        let waiting = || self.uplinks.iter().filter(|t| !t.ended());
        let limit = MAX_QUEUED_BYTES.max(max_upload as u64);
        if waiting().count() >= MAX_QUEUED_FILES {
            Some(format!("{MAX_QUEUED_FILES} files wait to be sent: cancel one or wait for one to end"))
        } else if waiting().map(|t| t.size).sum::<u64>() + self.staging + size > limit {
            Some(format!("the files that wait to be sent would hold more than {limit} bytes"))
        } else {
            None
        }
    }

    pub fn trim(list: &mut Vec<Transfer>) {
        while list.len() > KEPT {
            match list.iter().position(Transfer::ended) {
                Some(at) => list.remove(at),
                None => break,
            };
        }
    }
}

/// What the handlers and the routes of one GDS share.
pub(crate) struct Shared {
    state: Mutex<State>,
    /// The uplink handler has something to look at.
    pub wake: Notify,
    default_directory: Option<PathBuf>,
    /// Distinguishes the entities of this process from those of earlier runs.
    started: u128,
}

/// Refuse a chunk size whose data packet the framing layers do not carry (`max_packet`, from the framers).
/// `cfdp`: the packet is a File Data PDU.
pub(crate) fn chunk_fits(
    chunk: usize,
    cfdp: bool,
    max_packet: Option<usize>,
    said: Option<String>,
    dictionary: &Dictionary,
) -> Result<(), String> {
    let header = match cfdp {
        true => packet::descriptor_bytes(dictionary) + cfdp::pdu::FILE_DATA_OVERHEAD,
        false => packet::encode(
            &packet::descriptor(dictionary),
            0,
            &packet::FilePacket::Data { offset: 0, data: Vec::new() },
        )
        .len(),
    };
    match max_packet.map(|max| max.saturating_sub(header).min(usize::from(u16::MAX))) {
        Some(limit) if chunk > limit => Err(format!(
            "chunk size {chunk}: the configured framing carries packets of at most {} bytes, that is at most {limit} bytes of file data per packet{}",
            max_packet.unwrap_or_default(),
            said.map(|said| format!(" ({said})")).unwrap_or_default()
        )),
        _ => Ok(()),
    }
}

/// A hint, when the dictionary has the commands of the file component of the other protocol and none of
/// this one. The protocol stays the one configured: a deployment names its components as it likes.
pub(crate) fn protocol_hint(dictionary: &Dictionary, cfdp: bool) -> Option<String> {
    let has = |component| dictionary.commands.iter().any(|c| c.name.rsplit('.').nth(1) == Some(component));
    match (cfdp, has("cfdpManager"), has("fileDownlink")) {
        (false, true, false) => Some(
            "the dictionary has cfdpManager commands and the files protocol is fprime:              flight software with CfdpManager needs --files-protocol cfdp"
                .into(),
        ),
        (true, false, true) => Some(
            "the dictionary has fileDownlink commands, none of cfdpManager, and the files protocol is cfdp:              flight software with FileUplink and FileDownlink needs --files-protocol fprime"
                .into(),
        ),
        _ => None,
    }
}

impl Shared {
    pub fn state(&self) -> MutexGuard<'_, State> {
        // A poisoned lock only means a panic elsewhere; the data is still usable.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The options as given, before the run directory is known.
    fn read(&self, config: &PluginConfig) -> Result<Options> {
        Options::read(config, &self.default_directory)
    }

    pub fn options(&self, ctx: &Context) -> Result<Options> {
        let mut options = self.read(&ctx.config)?;
        options.in_run(ctx);
        Ok(options)
    }

    pub fn new_id(&self, prefix: &str) -> String {
        let mut state = self.state();
        state.next_id += 1;
        format!("{prefix}-{:x}-{}", self.started, state.next_id)
    }
}

/// Publish a record. A record that cannot be published (the GDS is stopping) is counted.
pub(crate) async fn publish(ctx: &Context, record: NewRecord) {
    if ctx.records.publish(record).await.is_err() {
        ctx.status.count("records_not_published", 1);
    }
}

struct FileDecoder {
    /// The packets are CFDP PDUs (`protocol = cfdp`).
    cfdp: bool,
}

impl Decoder for FileDecoder {
    fn matches(&self) -> PacketMatch {
        PacketMatch { packet_type: Some(PacketType::FILE), ..Default::default() }
    }

    fn decode(&self, bytes: &[u8], _: &PacketMeta, dict: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        let file_bytes = bytes.get(packet::descriptor_bytes(dict)..).unwrap_or_default();
        if self.cfdp {
            // Everything the handler acts on is decoded here, where a panic of the decoding is caught by
            // the router.
            let (header, pdu) = cfdp::pdu::decode(file_bytes).map_err(DecodeError)?;
            let body = groundkit_core::serde_json::to_value(cfdp::Received { header, pdu }).unwrap_or_default();
            return Ok(vec![NewRecord {
                raw: Bytes::copy_from_slice(file_bytes),
                ..NewRecord::new(KIND_PACKET, body)
            }]);
        }
        let (seq, file_packet) = packet::decode(file_bytes).map_err(DecodeError)?;
        // The handler decodes `raw` again; the body is for a client that watches the packets.
        let body = json!({"type": file_packet.name(), "seq": seq});
        Ok(vec![NewRecord { raw: Bytes::copy_from_slice(file_bytes), ..NewRecord::new(KIND_PACKET, body) }])
    }
}

const UI: &[(&str, &[u8])] = &[
    ("uplink.js", include_bytes!("../ui/uplink.js")),
    ("downlink.js", include_bytes!("../ui/downlink.js")),
    ("common.js", include_bytes!("../ui/common.js")),
];

impl Plugin for FilesPlugin {
    fn manifest(&self) -> Manifest {
        let option = |name, help, default| OptionSpec { name, help, default, secret: false };
        Manifest {
            name: NAME,
            version: env!("CARGO_PKG_VERSION"),
            // The events of the flight software end an uplink.
            requires_kinds: vec![groundkit_core::kinds::EVENT],
            options: vec![
                option(
                    "directory",
                    "Directory of uplink and downlink files (default: files in the log directory of the run)",
                    None,
                ),
                option(
                    "protocol",
                    "How files are transferred: fprime (Fw::FilePacket) or cfdp (CFDP class 1)",
                    Some("fprime"),
                ),
                option(
                    "chunk-size",
                    "Bytes of file data per uplink packet (default: 256; 981 with protocol cfdp)",
                    None,
                ),
                option("cooldown", "Seconds between two uplink packets, at most 60", Some("0.05")),
                option("timeout", "Seconds without progress after which a transfer fails", Some("20")),
                option(
                    "confirm",
                    "Seconds the answer of the flight software to an uplinked file is waited for after its last packet (default: 2; 5 with protocol cfdp)",
                    None,
                ),
                option("max-upload-bytes", "Largest file accepted for uplink", Some("67108864")),
                option("cfdp-ground-entity", "CFDP entity id of the ground", Some("100")),
                option("cfdp-flight-entity", "CFDP entity id of the flight software", Some("42")),
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        const FIELDS: &[FieldSpec] = &[
            FieldSpec { name: "state", pointer: "/state", ty: FieldType::Text },
            FieldSpec { name: "name", pointer: "/name", ty: FieldType::Text },
        ];
        reg.add_kind(KindSpec {
            transient: true,
            ..KindSpec::new(KIND_PACKET, "A file packet from the flight software")
        })?;
        for (kind, description) in [
            (KIND_UPLINK, "State and progress of a file uplink"),
            (KIND_DOWNLINK, "State and progress of a file downlink"),
        ] {
            reg.add_kind(KindSpec {
                fields: FIELDS,
                text_fields: &["/name", "/source", "/destination", "/reason"],
                has_entities: true,
                ..KindSpec::new(kind, description)
            })?;
        }
        reg.add_kind(KindSpec {
            text_fields: &["/reason", "/name"],
            ..KindSpec::new(KIND_PROBLEM, "A file packet that does not fit the transfer in progress")
        })?;
        // Any other value of the option is refused where all the options are read.
        reg.add_decoder(Arc::new(|config| {
            Ok(Box::new(FileDecoder { cfdp: config.get("protocol").as_deref() == Some("cfdp") }))
        }))?;

        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Notify::new(),
            default_directory: self.directory.clone(),
            started,
        });
        let for_check = shared.clone();
        reg.add_option_check(Arc::new(move |config, startup| {
            let options = for_check.read(config)?;
            chunk_fits(
                options.chunk,
                options.cfdp.is_some(),
                startup.max_packet,
                startup.packet_limit.clone(),
                startup.dictionary,
            )
            .map_err(Error::Config)
        }));
        let for_handler = shared.clone();
        reg.add_handler(Arc::new(move |config| {
            let options = for_handler.read(config)?;
            Ok(Box::new(uplink::UplinkHandler::new(for_handler.clone(), options)))
        }))?;
        let for_handler = shared.clone();
        reg.add_handler(Arc::new(move |config| {
            let options = for_handler.read(config)?;
            Ok(match options.cfdp {
                Some(cfdp::Entities { ground, .. }) => {
                    Box::new(cfdp::downlink::DownlinkHandler::new(for_handler.clone(), options, ground))
                }
                None => Box::new(downlink::DownlinkHandler::new(for_handler.clone(), options)),
            })
        }))?;
        reg.add_routes(routes::routes(shared))?;
        reg.add_query(groundkit_core::axum::http::Method::POST, "/files/uplink", routes::UPLOAD_QUERY)?;
        reg.add_tab(UiBundle { tab_id: "uplink", title: Some("Uplink"), order: 40, module: "uplink.js", files: UI })?;
        reg.add_tab(UiBundle {
            tab_id: "downlink",
            title: Some("Downlink"),
            order: 50,
            module: "downlink.js",
            files: UI,
        })?;
        reg.add_subcommand(Arc::new(cli::FileUplink))?;
        reg.add_subcommand(Arc::new(cli::Files))
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn without_a_directory_the_files_of_a_run_are_in_its_log_directory() {
        use groundkit_core::testing::{empty_dictionary, FakeGds};
        let logs = std::env::temp_dir().join(format!("groundkit-files-run-{}", std::process::id()));
        let config = groundkit_core::Config { logs: Some(logs.clone()), ..FakeGds::config() };
        let gds = FakeGds::start_with(&[], empty_dictionary(), config).await.unwrap();
        let ctx = gds.context("files");
        let run = ctx.run_dir.clone().expect("a plugin is told the log directory of the run");
        assert!(run.starts_with(&logs) && run.is_dir(), "{run:?}");

        let mut options = super::Options::read(&ctx.config, &None).unwrap();
        options.in_run(&ctx);
        assert_eq!(options.downlink_dir(), Ok(run.join("files/downlink")));
        assert_eq!(options.uplink_dir(), Ok(run.join("files/uplink")));
        // A directory that was given is kept.
        let mut given = super::Options::read(&ctx.config, &Some("/given".into())).unwrap();
        given.in_run(&ctx);
        assert_eq!(given.downlink_dir(), Ok("/given/downlink".into()));
        // Neither a directory nor a run: no place that another user of the machine could prepare.
        let nowhere = super::Options::read(&ctx.config, &None).unwrap();
        assert!(nowhere.downlink_dir().unwrap_err().contains("--files-directory"));
        assert!(nowhere.uplink_dir().is_err());
        gds.core.stop().await.unwrap();
        std::fs::remove_dir_all(logs).unwrap();
    }

    #[test]
    fn the_protocol_is_the_one_configured_and_cfdp_takes_the_defaults_of_cfdp_manager() {
        let read = |options: &[(&str, &str)]| {
            let mut config = groundkit_core::PluginConfig::default();
            for (name, value) in options {
                config.set(name, value);
            }
            super::Options::read(&config, &None).map(|options| (options.cfdp, options.chunk))
        };
        assert_eq!(read(&[]).unwrap(), (None, 256));
        // The entity ids alone do not select CFDP.
        assert_eq!(read(&[("protocol", "fprime"), ("cfdp-ground-entity", "7")]).unwrap(), (None, 256));
        let stock = super::cfdp::Entities { ground: 100, flight: 42 };
        assert_eq!(read(&[("protocol", "cfdp")]).unwrap(), (Some(stock), 981));
        let given =
            [("protocol", "cfdp"), ("cfdp-ground-entity", "7"), ("cfdp-flight-entity", "8"), ("chunk-size", "500")];
        assert_eq!(read(&given).unwrap(), (Some(super::cfdp::Entities { ground: 7, flight: 8 }), 500));
        for (name, value) in [("protocol", "CFDP"), ("protocol", "class2"), ("cfdp-ground-entity", "4294967296")] {
            let refused = read(&[(name, value)]).unwrap_err().to_string();
            assert!(refused.contains(name), "{name}={value}: {refused}");
        }
        // A File Data PDU is 2 bytes of packet type and 20 of header around its data: with the 1010
        // bytes the CCSDS framing carries, 988 bytes of data fit, and the 981 of the default do.
        let dictionary = groundkit_core::testing::empty_dictionary();
        let fits = |chunk, cfdp| super::chunk_fits(chunk, cfdp, Some(1010), None, &dictionary);
        assert_eq!((fits(981, true), fits(988, true)), (Ok(()), Ok(())));
        assert!(fits(989, true).unwrap_err().contains("at most 988 bytes of file data"));
        assert_eq!(fits(989, false), Ok(()));
    }

    #[test]
    fn options_that_are_no_usable_number_are_refused() {
        let read = |name: &str, value: &str| {
            let mut config = groundkit_core::PluginConfig::default();
            config.set(name, value);
            super::Options::read(&config, &None).map(|options| (options.chunk, options.cooldown, options.timeout))
        };
        // A number of seconds no duration holds was a panic.
        for (name, value) in [
            ("cooldown", "1e300"),
            ("timeout", "1e300"),
            // A duration, and one no clock can add to now: the downlink handler panicked on it.
            ("timeout", "1e19"),
            ("cooldown", "1e19"),
            ("timeout", "0"),
            ("timeout", "-1"),
            ("cooldown", "nan"),
            ("chunk-size", "0"),
            ("chunk-size", "65536"),
            ("chunk-size", "1.5"),
            ("max-upload-bytes", "4294967296"),
        ] {
            let refused = read(name, value).unwrap_err().to_string();
            assert!(refused.contains(name), "{name}={value}: {refused}");
        }
        let half = std::time::Duration::from_millis(500);
        assert_eq!(read("cooldown", "0.5").unwrap(), (256, half, std::time::Duration::from_secs(20)));
        assert_eq!(read("chunk-size", "65535").unwrap().0, 65535);
        // As given, and the most: 60 s is taken, more is not.
        assert_eq!(read("chunk-size", "256").unwrap().1, std::time::Duration::from_secs_f64(super::COOLDOWN));
        // What `--help` shows as the default is the number used.
        let shown = groundkit_core::Plugin::manifest(&super::FilesPlugin::default())
            .options
            .iter()
            .find(|option| option.name == "cooldown")
            .unwrap()
            .default;
        assert_eq!(shown, Some(super::COOLDOWN.to_string().as_str()));
        assert_eq!(read("cooldown", "60").unwrap().1, std::time::Duration::from_secs(60));
        assert!(read("cooldown", "60.5").unwrap_err().to_string().contains("between 0 and 60 seconds"));
    }

    #[test]
    fn every_transfer_state_is_read_back_from_its_name() {
        use super::TransferState::{self, *};
        for state in TransferState::ALL {
            assert_eq!(state.as_str().parse(), Ok(state));
            // A state added to the enum does not compile here until it is counted, and so added to `ALL`.
            let known = match state {
                Queued | Transferring | Finished | Sent | Failed | Canceled | Removed => 7,
            };
            assert_eq!(TransferState::ALL.len(), known);
        }
        assert_eq!("unknown".parse::<TransferState>(), Err(()));
    }

    #[test]
    fn the_queue_is_full_by_its_files_or_by_their_bytes() {
        use super::{State, Transfer, TransferState, MAX_QUEUED_BYTES, MAX_QUEUED_FILES};
        let transfer = |state, size| Transfer { state, size, ..Transfer::new(String::new(), TransferState::Queued) };
        let mut state =
            State { uplinks: vec![transfer(TransferState::Queued, 1); MAX_QUEUED_FILES - 1], ..State::default() };
        // Ended transfers do not count.
        state.uplinks.extend(vec![transfer(TransferState::Finished, MAX_QUEUED_BYTES); 3]);
        assert_eq!(state.full(1, 0), None);
        state.uplinks.push(transfer(TransferState::Transferring, 1));
        assert!(state.full(1, 0).unwrap().contains("100 files"));
        state.uplinks = vec![transfer(TransferState::Queued, MAX_QUEUED_BYTES - 10)];
        assert_eq!(state.full(10, 0), None);
        assert!(state.full(11, 0).unwrap().contains("bytes"));
        // One file of the largest size accepted always fits an empty queue.
        state.uplinks.clear();
        assert_eq!(state.full(u64::from(u32::MAX), u32::MAX as usize), None);
    }

    #[test]
    fn an_upload_name_is_what_follows_the_last_slash() {
        for (name, base) in
            [("a.bin", "a.bin"), ("/x/y/a.bin", "a.bin"), ("s_a\\b.txt", "s_a\\b.txt"), ("a\nb", "a\nb")]
        {
            assert_eq!(super::upload_name(name), Ok(base));
        }
        for name in ["", ".", "..", "a/", "a/..", "a\0b"] {
            assert!(super::upload_name(name).is_err(), "{name:?}");
        }
        assert_eq!(super::source_path("/tmp//u/./fprime-uplink/a.bin"), "/tmp/u/fprime-uplink/a.bin");
        assert_eq!(super::source_path("files/fprime-uplink/a.bin"), "files/fprime-uplink/a.bin");
    }

    #[test]
    fn a_name_is_one_path_component_inside_the_directory() {
        let directory = std::path::Path::new("/store/uplink");
        for (name, base) in [
            ("../../etc/passwd", "passwd"),
            ("..\\..\\boot.ini", "boot.ini"),
            ("/etc/passwd", "passwd"),
            ("C:\\dir\\a.bin", "a.bin"),
            ("a/b\\c", "c"),
            ("name with space.txt", "name with space.txt"),
        ] {
            assert_eq!(super::base_name(name), Ok(base));
            assert_eq!(super::path_inside(directory, name), Ok(directory.join(base)));
        }
        let long = "n".repeat(5000);
        assert_eq!(super::path_inside(directory, &long), Ok(directory.join(&long)));
        for name in ["", ".", "..", "a/..", "a\\..", "dir/", "/", "a\0b", "a/\0", "a\nb", "\u{7f}", "\u{85}"] {
            assert!(super::base_name(name).is_err(), "{name:?}");
            assert!(super::path_inside(directory, name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn a_downlinked_name_is_one_component_that_is_not_hidden() {
        for (destination, name) in [
            ("down.bin", "down.bin"),
            ("./DpCat/x.fdp", "DpCat_x.fdp"),
            ("/seq/a.bin", "seq_a.bin"),
            ("././/a", "a"),
            ("dir\\a.bin", "dir_a.bin"),
            (".hidden", "_.hidden"),
            ("./.hidden", "_.hidden"),
            ("../../outside.bin", "_.._.._outside.bin"),
            ("a/../b", "a_.._b"),
        ] {
            assert_eq!(super::downlink_name(destination).as_deref(), Ok(name));
            assert_eq!(super::base_name(name), Ok(name), "one component");
        }
        for destination in ["", ".", "..", "./", "/", "./..", "a\nb"] {
            assert!(super::downlink_name(destination).is_err(), "{destination:?}");
        }
    }

    #[test]
    fn a_flight_path_is_sent_as_given_or_refused() {
        let at_limit = format!("{}a", "\u{e9}".repeat(127));
        for path in ["a.bin", "/dir/a.bin", "name with space.txt", "\u{fc}ni-\u{e9}.txt", "../a", "a\\..", &at_limit] {
            assert_eq!(super::flight_path("destination", path), Ok(()), "{path:?}");
            assert_eq!(super::flight_path_notice(path).is_some(), !path.is_ascii());
        }
        for (path, message) in [
            ("", "the destination path is empty"),
            ("a\0", "the destination path holds a control character"),
            ("a\u{1f}b", "the destination path holds a control character"),
            ("\u{7f}", "the destination path holds a control character"),
            (".", "the destination path names no file (it ends in \".\")"),
            ("dir/..", "the destination path names no file (it ends in \"..\")"),
            ("dir/", "the destination path names no file (it ends in \"\")"),
            (
                &"\u{e9}".repeat(128),
                "the destination path is 256 bytes long in UTF-8; the file packet carries at most 255",
            ),
        ] {
            assert_eq!(super::flight_path("destination", path), Err(message.to_string()));
        }
    }

    #[test]
    fn destination_is_given_or_joined_to_a_directory() {
        for (destination, directory, expected) in [
            (None, Some(""), "a.bin"),
            (None, Some("."), "./a.bin"),
            (None, Some("/"), "/a.bin"),
            (None, Some("dir"), "dir/a.bin"),
            (None, Some("dir/"), "dir/a.bin"),
            (Some("x/y.bin"), Some("dir"), "x/y.bin"),
            (Some("x/y.bin"), None, "x/y.bin"),
        ] {
            assert_eq!(super::uplink_destination(destination, directory, "a.bin").unwrap(), expected);
        }
        // Neither a destination nor a directory: refused, not sent to the root of the spacecraft.
        assert!(super::uplink_destination(None, None, "a.bin").is_err());
        assert!(super::uplink_destination(Some(""), None, "a.bin").is_err());
    }
}
