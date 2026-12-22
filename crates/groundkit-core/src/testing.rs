//! Test doubles for plugin tests (MNT-2): a storage that fails on demand, a scripted adapter, a
//! trivial framing layer, a core started on them, and the storage conformance suite.

use crate::{
    async_trait, Adapter, Config, Core, Deframe, Deframed, Error, Frame, FramingLayer, LinkReader, LinkState,
    LinkWriter, Manifest, MemoryStorage, PacketMeta, Page, PeerInfo, Plugin, Query, Record, Registry, Result, RunInfo,
    Storage, StorageConfig,
};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use groundkit_dictionary::Dictionary;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// What a `FaultyStorage` does with the next `append` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    /// `append` returns an error, except for an empty batch, which writes nothing.
    Fail,
    /// `append` returns an error for a batch that holds a record of this kind.
    FailKind(&'static str),
    /// `append` does not return until the fault is changed; it then does what the new one says.
    Hang,
    /// `append` panics.
    Panic,
    /// `query`, `latest`, `runs` and `dictionary` do not return until the fault is changed; `append` stores.
    ReadsHang,
}

/// A memory storage whose `append` fails, hangs or panics when the test says so: the double
/// for the storage failure path of the pipeline (STO-9).
pub struct FaultyStorage {
    inner: MemoryStorage,
    fault: tokio::sync::watch::Sender<Fault>,
}

impl Default for FaultyStorage {
    fn default() -> Self {
        FaultyStorage { inner: MemoryStorage::default(), fault: tokio::sync::watch::channel(Fault::None).0 }
    }
}

impl FaultyStorage {
    pub fn set(&self, fault: Fault) {
        self.fault.send_replace(fault);
    }

    /// Returns once the fault is not `ReadsHang`.
    async fn read(&self) -> Result<()> {
        let mut fault = self.fault.subscribe();
        fault.wait_for(|fault| *fault != Fault::ReadsHang).await.map_err(|_| Error::storage("storage dropped"))?;
        Ok(())
    }
}

#[async_trait]
impl Storage for FaultyStorage {
    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        self.inner.open(cfg).await
    }
    async fn append(&self, batch: &[Record]) -> Result<()> {
        let mut fault = self.fault.subscribe();
        loop {
            let now = *fault.borrow_and_update();
            match now {
                Fault::None | Fault::ReadsHang => return self.inner.append(batch).await,
                Fault::Fail if batch.is_empty() => return Ok(()),
                Fault::Fail => return Err(Error::storage("disk full")),
                Fault::FailKind(kind) if batch.iter().any(|r| r.kind == kind) => {
                    return Err(Error::storage("disk full"));
                }
                Fault::FailKind(_) => return self.inner.append(batch).await,
                Fault::Hang => fault.changed().await.map_err(|_| Error::storage("storage dropped"))?,
                Fault::Panic => panic!("storage bug"),
            }
        }
    }
    async fn dictionary(&self, run: u32) -> Result<Option<Vec<u8>>> {
        self.read().await?;
        self.inner.dictionary(run).await
    }
    async fn query(&self, q: &Query) -> Result<Page> {
        self.read().await?;
        self.inner.query(q).await
    }
    async fn latest(&self, q: &Query) -> Result<Page> {
        self.read().await?;
        self.inner.latest(q).await
    }
    async fn runs(&self) -> Result<Vec<RunInfo>> {
        self.read().await?;
        self.inner.runs().await
    }
    async fn close(&self) -> Result<()> {
        self.inner.close().await
    }
}

/// What the test does to the scripted link.
enum Step {
    Data(Bytes),
    Close,
}

struct Script {
    /// The steps to come and what is left of a chunk larger than the reader's buffer.
    incoming: tokio::sync::Mutex<(mpsc::UnboundedReceiver<Step>, Bytes)>,
    sent: Mutex<Vec<Bytes>>,
    writes: Mutex<Writes>,
    connect_error: Mutex<Option<String>>,
}

/// What a scripted link does with a write.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Writes {
    #[default]
    Accept,
    /// The write returns an error.
    Fail,
    /// The write never completes, as to a peer that stopped reading.
    Stall,
}

/// An adapter driven by the test: it connects at once, delivers the bytes the test
/// pushes, and keeps what the GDS writes.
pub struct ScriptedAdapter(Arc<Script>);

/// The test's end of a `ScriptedAdapter`.
#[derive(Clone)]
pub struct ScriptHandle {
    steps: mpsc::UnboundedSender<Step>,
    script: Arc<Script>,
}

impl ScriptedAdapter {
    pub fn new() -> (ScriptedAdapter, ScriptHandle) {
        let (steps, incoming) = mpsc::unbounded_channel();
        let script = Arc::new(Script {
            incoming: tokio::sync::Mutex::new((incoming, Bytes::new())),
            sent: Mutex::new(Vec::new()),
            writes: Mutex::default(),
            connect_error: Mutex::default(),
        });
        (ScriptedAdapter(script.clone()), ScriptHandle { steps, script })
    }
}

impl ScriptHandle {
    /// Deliver bytes to the GDS as one read.
    pub fn push(&self, data: &[u8]) {
        let _ = self.steps.send(Step::Data(Bytes::copy_from_slice(data)));
    }

    /// Close the connection; the adapter reconnects on the next attempt.
    pub fn close(&self) {
        let _ = self.steps.send(Step::Close);
    }

    /// What happens to the writes of the GDS from now on.
    pub fn set_writes(&self, writes: Writes) {
        *self.script.writes.lock().unwrap_or_else(|e| e.into_inner()) = writes;
    }

    /// Make every connection attempt fail with this error, or succeed again with `None`.
    pub fn fail_connect(&self, error: Option<&str>) {
        *self.script.connect_error.lock().unwrap_or_else(|e| e.into_inner()) = error.map(str::to_string);
    }

    /// Every write of the GDS so far.
    pub fn sent(&self) -> Vec<Bytes> {
        self.script.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// An adapter factory for `Registry::add_adapter` sharing this script.
    pub fn factory(&self) -> crate::AdapterFactory {
        let script = self.script.clone();
        Arc::new(move |_| Ok(Box::new(ScriptedAdapter(script.clone())) as Box<dyn Adapter>))
    }
}

#[async_trait]
impl Adapter for ScriptedAdapter {
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)> {
        if let Some(error) = self.0.connect_error.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Err(Error::link(error));
        }
        let peer = PeerInfo { address: "scripted".into(), message_boundaries: false };
        Ok((Box::new(ScriptedAdapter(self.0.clone())), Box::new(ScriptedAdapter(self.0.clone())), peer))
    }
}

#[async_trait]
impl LinkReader for ScriptedAdapter {
    async fn read(&mut self, buf: &mut BytesMut) -> Result<usize> {
        let mut incoming = self.0.incoming.lock().await;
        if incoming.1.is_empty() {
            match incoming.0.recv().await {
                Some(Step::Data(data)) => incoming.1 = data,
                Some(Step::Close) | None => return Ok(0),
            }
        }
        // As a socket read: no more than the room the caller reserved, 64 bytes when none.
        let room = match buf.capacity() - buf.len() {
            0 => 64,
            room => room,
        };
        let take = room.min(incoming.1.len());
        let data = incoming.1.split_to(take);
        buf.extend_from_slice(&data);
        Ok(data.len())
    }
}

#[async_trait]
impl LinkWriter for ScriptedAdapter {
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let writes = *self.0.writes.lock().unwrap_or_else(|e| e.into_inner());
        match writes {
            Writes::Accept => {}
            Writes::Fail => return Err(Error::link("broken pipe")),
            Writes::Stall => std::future::pending().await,
        }
        self.0.sent.lock().unwrap_or_else(|e| e.into_inner()).push(Bytes::copy_from_slice(data));
        Ok(())
    }
}

/// A framing layer for tests: each packet is preceded by its length as a `U16`.
/// A zero length is an error, to exercise the failure path.
pub struct LengthFraming;

impl LengthFraming {
    pub fn frame(packet: &[u8]) -> Vec<u8> {
        let mut out = (packet.len() as u16).to_be_bytes().to_vec();
        out.extend_from_slice(packet);
        out
    }
}

impl FramingLayer for LengthFraming {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        Box::new(LengthFraming)
    }
    fn framer(&self) -> Box<dyn Frame> {
        Box::new(LengthFraming)
    }
}

impl Deframe for LengthFraming {
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()> {
        while input.len() >= 2 {
            let len = u16::from_be_bytes([input[0], input[1]]) as usize;
            if len == 0 {
                return Err(Error::link("zero-length frame"));
            }
            if input.len() < 2 + len {
                break;
            }
            input.advance(2);
            let bytes = input.split_to(len).freeze();
            out.push(Deframed::Packet { bytes, meta: PacketMeta::default() });
        }
        Ok(())
    }
}

impl Frame for LengthFraming {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        if packet.len() > u16::MAX as usize {
            return Err(Error::Invalid(format!("packet of {} bytes does not fit the frame", packet.len())));
        }
        out.put_slice(&LengthFraming::frame(packet));
        Ok(())
    }
}

/// Registers the test doubles: storage `memory`, adapter `scripted`, framing `length`.
struct Doubles(ScriptHandle);

impl Plugin for Doubles {
    fn manifest(&self) -> Manifest {
        Manifest { name: "test-doubles", version: crate::VERSION, ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_storage("memory", Arc::new(MemoryStorage::default()))?;
        reg.add_adapter("scripted", self.0.factory())?;
        reg.add_framing_layer("length", Arc::new(|_, _| Ok(Arc::new(LengthFraming))))?;
        reg.add_framing_profile("length", &["length"])
    }
}

/// A core running on the test doubles: the fake context of a plugin test.
pub struct FakeGds {
    pub core: Arc<Core>,
    /// The flight side of the link. Frames are `LengthFraming::frame(packet)`.
    pub link: ScriptHandle,
}

impl FakeGds {
    /// Register `plugins` beside the test doubles and start the core with the link up.
    pub async fn start(plugins: &[&dyn Plugin], dictionary: Dictionary) -> Result<FakeGds> {
        let gds = Self::start_with(plugins, dictionary, Self::config()).await?;
        gds.wait_for_link(LinkState::Connected).await;
        Ok(gds)
    }

    /// The configuration of the test doubles: nothing is written to disk.
    pub fn config() -> Config {
        Config {
            comm: "scripted".into(),
            framing: "length".into(),
            storage: "memory".into(),
            logs: None,
            ..Default::default()
        }
    }

    /// As `start` with a given configuration, without waiting for the link to connect.
    pub async fn start_with(plugins: &[&dyn Plugin], dictionary: Dictionary, config: Config) -> Result<FakeGds> {
        let (_, link) = ScriptedAdapter::new();
        let mut registry = Registry::new();
        registry.register(&Doubles(link.clone()))?;
        for plugin in plugins {
            registry.register(*plugin)?;
        }
        let core = Arc::new(Core::start(registry, config, dictionary).await?);
        core.start_link()?;
        Ok(FakeGds { core, link })
    }

    /// The context plugin `name` would receive.
    pub fn context(&self, name: &str) -> crate::Context {
        self.core.context(name)
    }

    /// Deliver one packet from the flight side and wait until its records are stored.
    pub async fn receive(&self, packet: &[u8]) {
        let before = self.core.status.snapshot()["counters"]["packets_received"].as_u64().unwrap_or(0);
        self.link.push(&LengthFraming::frame(packet));
        for _ in 0..2000 {
            let now = self.core.status.snapshot()["counters"]["packets_received"].as_u64().unwrap_or(0);
            if now > before {
                self.core.records.flush().await;
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("packet not received");
    }

    pub async fn wait_for_link(&self, state: LinkState) {
        for _ in 0..5000 {
            if self.core.status.link() == state {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("link did not become {}", state.as_str());
    }

    /// Every stored record of the given kinds (all kinds when empty).
    pub async fn records(&self, kinds: &[&str]) -> Vec<Record> {
        self.core.records.flush().await;
        let query = Query { kinds: kinds.iter().map(|k| k.to_string()).collect(), ..Default::default() };
        self.core.records.query(query).await.expect("query").records
    }
}

/// The smallest dictionary that loads, for tests that need no definitions.
pub fn empty_dictionary() -> Dictionary {
    let text = r#"{"typeDefinitions":[],"commands":[],"events":[],"telemetryChannels":[]}"#;
    Dictionary::parse("empty", text).expect("empty dictionary")
}

pub mod conformance;
