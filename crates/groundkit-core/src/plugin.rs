//! The extension points (docs/architecture.md, "What is a plugin"; docs/plugins.md).

use crate::{
    Config, Context, Filter, MetaValue, NewRecord, PacketMeta, Page, PluginConfig, Query, Record, RecordStream,
    Registry, Result, RunInfo, StorageConfig,
};
use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use groundkit_dictionary::Dictionary;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;

/// One option of a plugin. Option `name` of plugin `p` is `--p-name` on the command line,
/// `[plugins.p] name` in the configuration file and `name` in `PluginConfig` (docs/plugins.md, "A plugin").
#[derive(Debug, Clone)]
pub struct OptionSpec {
    /// Unique within the plugin.
    pub name: &'static str,
    pub help: &'static str,
    pub default: Option<&'static str>,
    /// Redacted wherever the configuration is displayed.
    pub secret: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub name: &'static str,
    pub version: &'static str,
    pub options: Vec<OptionSpec>,
    /// Kinds another plugin must register for this one to work.
    pub requires_kinds: Vec<&'static str>,
    /// Route prefixes (`Routes::prefix`) another plugin must register for this one to work.
    pub requires_routes: Vec<&'static str>,
}

pub trait Plugin: Send + Sync + 'static {
    fn manifest(&self) -> Manifest;
    /// Declare implementations; no I/O here.
    fn register(&self, reg: &mut Registry) -> Result<()>;
}

/// What a check of options is given besides the options: known once the dictionary and the framing are.
pub struct Startup<'a> {
    pub dictionary: &'a Dictionary,
    /// The largest packet the configured framing layers carry; `None` when they set no limit.
    pub max_packet: Option<usize>,
    /// What sets that limit, in the words of the layers that have something to say (`FramingLayer::limit`).
    pub packet_limit: Option<String>,
}

pub type OptionCheck = Arc<dyn Fn(&PluginConfig, &Startup) -> Result<()> + Send + Sync>;

// Link

#[derive(Debug, Clone, Default)]
pub struct PeerInfo {
    pub address: String,
    /// True when each read is one whole message (UDP).
    pub message_boundaries: bool,
}

#[async_trait]
pub trait Adapter: Send {
    /// Returns two independent halves: the core reads and writes from two tasks.
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)>;
    /// The arguments with which a flight application started on this machine reaches this adapter
    /// (`fprime-gk run --app`); `None` when the adapter cannot say.
    fn app_arguments(&self) -> Option<Vec<String>> {
        None
    }
    /// What the operator should know of this adapter as it is configured (it listens where other machines
    /// reach it, `options::exposure_warning`): shown in the status and the log.
    fn warning(&self) -> Option<String> {
        None
    }
}

#[async_trait]
pub trait LinkReader: Send {
    /// Append to `buf`; 0 means the link closed.
    async fn read(&mut self, buf: &mut BytesMut) -> Result<usize>;
}

#[async_trait]
pub trait LinkWriter: Send {
    async fn write(&mut self, data: &[u8]) -> Result<()>;
}

/// Builds a framing layer at startup from the options of its plugin and the dictionary. An option the
/// layer cannot use is an error here, which `fprime-gk run` and `fprime-gk check` report before anything is opened.
pub type FramingFactory = Arc<dyn Fn(&PluginConfig, &Dictionary) -> Result<Arc<dyn FramingLayer>> + Send + Sync>;

/// One framing layer as configured for the run: it gives the deframer of each connection and the framers.
pub trait FramingLayer: Send + Sync {
    /// The receive direction, built for each connection and again after it failed.
    fn deframer(&self, peer: &PeerInfo) -> Box<dyn Deframe>;
    /// The send direction, built once for the run.
    fn framer(&self) -> Box<dyn Frame>;
    /// A framer whose frames are never sent, used to find the largest packet the layer carries. A layer whose
    /// framers share state (a count of the frames sent) gives one here that does not share it.
    fn trial_framer(&self) -> Box<dyn Frame> {
        self.framer()
    }
    /// What limits the packets this layer frames, when an operator can change it: named in a refusal.
    fn limit(&self) -> Option<String> {
        None
    }
}

/// The packets a layer emits are the input stream of the next layer. A layer that
/// demultiplexes (virtual channels, application identifiers) owns the reassembly: it
/// emits whole inner packets, each with the metadata of its own channel.
pub trait Deframe: Send {
    /// Consume whole frames from the front of `input`; leave an incomplete frame in place.
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()>;
}

pub trait Frame: Send {
    /// `meta` is what the sender says about the packet (an application identifier, a
    /// virtual channel); empty when it says nothing.
    fn frame(&mut self, packet: &[u8], meta: &PacketMeta, out: &mut BytesMut) -> Result<()>;
}

pub enum Deframed {
    Packet { bytes: Bytes, meta: PacketMeta },
    Discarded { bytes: Bytes, reason: String },
}

// Data

/// The F Prime packet type field (`FwPacketDescriptorType`) at the start of a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketType(pub u32);

impl PacketType {
    // The values of F Prime as distributed. A project may give a type another value in the
    // `ComCfg.Apid` of its dictionary: `in_dictionary` is the value on the link.
    pub const COMMAND: PacketType = PacketType(0);
    pub const TELEMETRY: PacketType = PacketType(1);
    pub const EVENT: PacketType = PacketType(2);
    pub const FILE: PacketType = PacketType(3);
    pub const PACKETIZED_TELEMETRY: PacketType = PacketType(4);

    /// The value this packet type has on the link of the flight software of `dict`: for one of the
    /// constants above, the value its name has in the enumeration `ComCfg.Apid` when the dictionary
    /// defines it (`FW_PACKET_COMMAND`, `FW_PACKET_TELEM`, `FW_PACKET_LOG`, `FW_PACKET_FILE`,
    /// `FW_PACKET_PACKETIZED_TLM`); any other type, or a name the dictionary does not have, is unchanged.
    /// The router applies it to the match rule of every decoder; an encoder calls it for the type it writes.
    pub fn in_dictionary(self, dict: &Dictionary) -> PacketType {
        let name = match self {
            PacketType::COMMAND => "FW_PACKET_COMMAND",
            PacketType::TELEMETRY => "FW_PACKET_TELEM",
            PacketType::EVENT => "FW_PACKET_LOG",
            PacketType::FILE => "FW_PACKET_FILE",
            PacketType::PACKETIZED_TELEMETRY => "FW_PACKET_PACKETIZED_TLM",
            _ => return self,
        };
        let Some(groundkit_dictionary::Type::Enum { constants, .. }) = dict.types.get("ComCfg.Apid") else {
            return self;
        };
        let value = constants.iter().find(|(constant, _)| constant == name).map(|(_, value)| *value);
        value.and_then(|value| u32::try_from(value).ok()).map_or(self, PacketType)
    }
}

/// What the router sends to a decoder: every field given must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PacketMatch {
    pub packet_type: Option<PacketType>,
    pub meta: Vec<(String, MetaValue)>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct DecodeError(pub String);

pub trait Decoder: Send + Sync {
    fn matches(&self) -> PacketMatch;
    /// `packet` starts with the packet type field. The decoder sets `raw` of each record
    /// to that item's own bytes, in the layout its kind describes. The router fills in
    /// `meta` when the decoder leaves it empty.
    fn decode(&self, packet: &[u8], meta: &PacketMeta, dict: &Dictionary) -> Result<Vec<NewRecord>, DecodeError>;
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ValidationError(pub String);

/// A validated request: the packet to send and the content of its record.
#[derive(Debug, Clone)]
pub struct Encoded {
    pub packet: Bytes,
    pub id: Option<u32>,
    pub body: serde_json::Value,
    /// Given to the framing layers with the packet; empty when there is nothing to say.
    pub meta: PacketMeta,
}

pub trait Encoder: Send + Sync {
    /// The request kind this encoder serves, e.g. `command`.
    fn request_kind(&self) -> &'static str;
    /// The kind of the record published for every send, accepted or not.
    fn record_kind(&self) -> &'static str;
    fn encode(&self, request: &serde_json::Value, dict: &Dictionary) -> Result<Encoded, ValidationError>;
}

#[async_trait]
pub trait Handler: Send {
    fn subscription(&self) -> Filter;
    async fn run(self: Box<Self>, ctx: Context, records: RecordStream) -> Result<()>;
}

/// What a storage says about its file (STO-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageInfo {
    pub size_bytes: u64,
    /// Room left on the file system of the store.
    pub free_bytes: u64,
    /// The room left is below what the storage was configured to warn at.
    pub low_space: bool,
}

#[async_trait]
pub trait Storage: Send + Sync {
    /// Open the store and begin a new run. With `cfg.read_only`, begin none and return
    /// the last run of the store.
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo>;
    /// What `open` would be refused for, as far as it is seen without opening, making or changing a file:
    /// `fprime-gk check` asks. `cfg` has no dictionary, and `run_dir` is the log directory, not that of a run.
    fn check(&self, _cfg: &StorageConfig) -> Result<()> {
        Ok(())
    }
    /// Store records in `seq` order; a record whose `seq` is already stored is left as it is.
    /// The pipeline gives each batch once and awaits the answer, also past the commit time-out:
    /// the batch is lost (a gap) when this returns an error or panics, stored when it returns `Ok`.
    async fn append(&self, batch: &[Record]) -> Result<()>;
    /// Make `through` the highest sequence number that may have been handed out: the next
    /// run starts after it (STO-14). A storage that does not outlive the process ignores it.
    async fn reserve(&self, _through: u64) -> Result<()> {
        Ok(())
    }
    /// The dictionary JSON of a run (STO-4, STO-5); `None` when the run is not known.
    async fn dictionary(&self, _run: u32) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    /// One page of history, in `seq` order. A storage that stops before the end of what could match
    /// (the page is full, or it has read as many rows as it reads for one page) sets `Page::next`.
    async fn query(&self, q: &Query) -> Result<Page>;
    /// The size of the store and the room left for it (STO-16); `None` for a storage without a file.
    async fn info(&self) -> Result<Option<StorageInfo>> {
        Ok(None)
    }
    /// The latest matching record per entity (kinds with entities) or per identifier.
    async fn latest(&self, q: &Query) -> Result<Page>;
    async fn runs(&self) -> Result<Vec<RunInfo>>;
    async fn close(&self) -> Result<()>;
}

// Front ends

/// Routes served under `/api/v1/<prefix>`.
pub struct Routes {
    pub prefix: &'static str,
    pub router: axum::Router<Context>,
}

/// A browser tab: an ES module served at `/ui/plugins/<tab_id>/<module>`.
#[derive(Clone, Copy)]
pub struct UiBundle {
    pub tab_id: &'static str,
    /// `None`: no tab; the module is loaded for its `setup` only (a renderer, an input).
    pub title: Option<&'static str>,
    pub order: u32,
    pub module: &'static str,
    /// The files of the tab compiled into the plugin, as `(path, content)`, e.g. from `include_bytes!`.
    pub files: &'static [(&'static str, &'static [u8])],
}

pub trait Subcommand: Send + Sync {
    fn command(&self) -> clap::Command;
    /// The options of the core and of the plugins (`dictionary`, `bind`, `files-chunk-size`, ...) this
    /// subcommand honours. Any other one given on its command line is refused: it configures `fprime-gk run`,
    /// and would be accepted here without effect.
    fn honours(&self) -> &'static [&'static str] {
        &[]
    }
    fn run(&self, args: &clap::ArgMatches, env: &CliEnv) -> Result<ExitCode>;
}

/// Where a running GDS is reached by online command-line tools.
#[derive(Debug, Clone)]
pub struct ApiClient {
    pub base_url: String,
}

pub struct CliEnv<'a> {
    pub config: &'a Config,
    pub registry: &'a Registry,
    pub dictionary: &'a dyn Fn() -> Result<Arc<Dictionary>>,
    /// Open the configured database read-only, for offline tools: the storage and its last run.
    pub storage: &'a dyn Fn() -> Result<(Arc<dyn Storage>, RunInfo)>,
    pub client: &'a dyn Fn() -> Result<ApiClient>,
}

/// What `AfterStop::run` gives: its work, which the core runs and may end at any point where it waits.
pub type AfterStopRun = Pin<Box<dyn Future<Output = Result<()>> + Send>>;

/// What a plugin does with the records of a run when it stops (`Registry::add_after_stop`).
pub struct AfterStop {
    /// Begins the one line the log gets when `run` fails or is not done in time: what is missing, and how to get it.
    pub failed: &'static str,
    pub run: Arc<dyn Fn(Stopped) -> AfterStopRun + Send + Sync>,
}

/// A run that stops in order: its last record is stored, and the storage is still open.
pub struct Stopped {
    /// The log directory of the run.
    pub run_dir: PathBuf,
    /// The storage of the run: to read, not to write.
    pub storage: Arc<dyn Storage>,
    pub run: RunInfo,
}

pub type AdapterFactory = Arc<dyn Fn(&PluginConfig) -> Result<Box<dyn Adapter>> + Send + Sync>;
pub type HandlerFactory = Arc<dyn Fn(&PluginConfig) -> Result<Box<dyn Handler>> + Send + Sync>;
pub type DecoderFactory = Arc<dyn Fn(&PluginConfig) -> Result<Box<dyn Decoder>> + Send + Sync>;
pub type EncoderFactory = Arc<dyn Fn(&PluginConfig) -> Result<Box<dyn Encoder>> + Send + Sync>;
