use crate::{
    spawn_supervised, Config, Error, Link, PipelineOptions, PluginConfig, Records, Registry, Result, Router, RunInfo,
    Status, StatusHandle, Stopped, Storage, StorageConfig, Timestamp, Uplink, VERSION,
};
use groundkit_dictionary::Dictionary;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// How long `Core::stop` waits for the link and the handlers.
const STOP_TASKS: Duration = Duration::from_secs(2);
/// How long `Core::stop` waits for storage to flush and close.
const STOP_STORAGE: Duration = Duration::from_secs(3);
/// The most `Core::stop` gives what plugins do with the stored run (`Registry::add_after_stop`), of the time
/// the tasks did not use.
const AFTER_STOP: Duration = Duration::from_secs(1);
/// The end of `AFTER_STOP` that work ended for being late has to drop what it holds (remove a file half written).
const AFTER_STOP_ENDS: Duration = Duration::from_millis(200);

/// Tells plugin tasks to stop. Cheap to clone.
#[derive(Clone)]
pub struct ShutdownToken(watch::Receiver<bool>);

impl ShutdownToken {
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Completes when the GDS is stopping.
    pub async fn cancelled(&mut self) {
        // An error means the core is gone, which is a stop as well.
        let _ = self.0.wait_for(|stop| *stop).await;
    }
}

/// What a plugin receives when started.
#[derive(Clone)]
pub struct Context {
    pub dictionary: Arc<Dictionary>,
    pub records: Records,
    pub uplink: Uplink,
    pub status: StatusHandle,
    pub config: PluginConfig,
    /// The log directory of this run: where a plugin keeps the files it writes. `None` when the GDS
    /// has no log directory or is read-only.
    pub run_dir: Option<PathBuf>,
    /// Of a read-only GDS (`--replay`, `--read-only`), the directory of the database it serves: the log
    /// directory of the stored run when the database is the one of a run. To read from, never to write to.
    pub stored_dir: Option<PathBuf>,
    pub shutdown: ShutdownToken,
}

/// The running core, in the start order of docs/architecture.md, "Start, stop and faults".
pub struct Core {
    pub registry: Arc<Registry>,
    pub config: Arc<Config>,
    pub dictionary: Arc<Dictionary>,
    pub records: Records,
    pub uplink: Uplink,
    pub link: Link,
    pub status: Status,
    pub run: RunInfo,
    /// The log directory of this run (LNK-18); `None` without `logs` or when read-only.
    pub run_dir: Option<PathBuf>,
    /// Built by `start`, before anything is written; taken by `start_link`.
    adapter: std::sync::Mutex<Option<Box<dyn crate::Adapter>>>,
    router: Arc<Router>,
    stop: watch::Sender<bool>,
    /// The link task and the handler tasks, joined by `stop`.
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
}

impl Core {
    /// Open storage and begin a run, start the pipeline and the handlers. The link stays
    /// down until `start_link`, which the caller runs last, after the server shell is up.
    ///
    /// With `config.read_only` no run begins, nothing is written and the link and the
    /// handlers are never started: the core only serves what the storage holds (STO-12).
    pub async fn start(registry: Registry, config: Config, dictionary: Dictionary) -> Result<Core> {
        Core::start_after(registry, config, dictionary, |_, _| Ok(())).await
    }

    /// As `start`, with `launch` run once the link address is taken and the run directory exists, before
    /// storage is opened: when it fails nothing is left, and no run begins. It is given what the adapter says
    /// of how a flight application reaches it (`Adapter::app_arguments`) and the run directory. Not called
    /// with `config.read_only`.
    pub async fn start_after(
        registry: Registry,
        config: Config,
        dictionary: Dictionary,
        launch: impl FnOnce(Option<Vec<String>>, Option<&std::path::Path>) -> Result<()>,
    ) -> Result<Core> {
        let Preflight { layers, decoders, encoders, handlers, .. } = preflight(&registry, &config, &dictionary)?;
        let status = Status::default();
        let dictionary = Arc::new(dictionary);
        let plugins: Vec<String> = registry.manifests.iter().map(|m| m.name.to_string()).collect();
        // Before the run directory and the storage exist: a port in use or a bad address leaves nothing behind.
        let adapter = match config.read_only {
            true => None,
            false => {
                let (plugin, factory) = &registry.adapters[&config.comm];
                Some(factory(&config.plugin_config(&registry, plugin).unwrap_or_default())?)
            }
        };
        let (run_dir, made_logs) = match (&config.logs, config.read_only) {
            (Some(logs), false) => {
                let made_logs = !logs.exists();
                (Some(create_run_dir(logs)?), made_logs)
            }
            _ => (None, false),
        };
        // A start refused from here on removes the run directory it made.
        let refused = |e: Error| {
            discard_run_dir(run_dir.as_deref(), made_logs);
            e
        };

        if let Some(adapter) = &adapter {
            launch(adapter.app_arguments(), run_dir.as_deref()).map_err(refused)?;
        }

        // Before storage begins a run.
        let raw_log = match &run_dir {
            Some(dir) => {
                let path = dir.join("raw.log");
                Some(std::fs::File::create(&path).map_err(|e| refused(at(&path, e)))?)
            }
            None => None,
        };

        let storage = named(&registry.storages, "storage", &config.storage)?.1.clone();
        let opened = storage.open(&storage_config(&registry, &config, Some(&dictionary), run_dir.clone())).await;
        let run = opened.map_err(refused)?;
        if !config.read_only {
            warn_if_dictionary_changed(storage.as_ref(), &run, &status).await;
            warn_if_several_packet_sets(&dictionary, &status);
        }
        let options = PipelineOptions {
            commit_timeout: Duration::from_millis(config.commit_timeout_ms),
            read_only: config.read_only,
        };
        let records = Records::start_with(storage, &run, &registry.kinds, status.clone(), options);
        records.report_storage_info().await;
        if config.read_only {
            records.seek_stored_end(&run).await?;
        }

        let link = Link::with_raw_log(layers, status.clone(), raw_log);
        let uplink = Uplink::new(encoders, dictionary.clone(), link.clone(), records.clone(), run.run);

        let core = Core {
            router: Arc::new(Router::new(&decoders, &dictionary)),
            registry: Arc::new(registry),
            config: Arc::new(config),
            dictionary,
            records,
            uplink,
            link,
            status,
            run,
            run_dir,
            adapter: std::sync::Mutex::new(adapter),
            stop: watch::channel(false).0,
            tasks: Default::default(),
        };
        if core.config.read_only {
            core.link.set_enabled(false);
            core.status.set_link(crate::LinkState::Disabled, None);
            return Ok(core);
        }
        for name in &plugins {
            core.status.handle(name).set_state("registered");
        }
        for (plugin, handler) in handlers {
            let ctx = core.context(&plugin);
            let stream = core.records.subscribe(handler.subscription(), None);
            let task = spawn_supervised(&plugin, core.records.clone(), core.status.clone(), handler.run(ctx, stream));
            core.keep(task);
        }
        Ok(core)
    }

    /// The context of one plugin: shared services with that plugin's options and status.
    pub fn context(&self, plugin: &str) -> Context {
        Context {
            dictionary: self.dictionary.clone(),
            records: self.records.clone(),
            uplink: self.uplink.clone(),
            status: self.status.handle(plugin),
            // Checked at start, so this cannot fail for a registered plugin.
            config: self.config.plugin_config(&self.registry, plugin).unwrap_or_default(),
            run_dir: self.run_dir.clone(),
            stored_dir: match (&self.config.database, self.config.read_only) {
                (Some(database), true) => database.parent().map(PathBuf::from),
                _ => None,
            },
            shutdown: ShutdownToken(self.stop.subscribe()),
        }
    }

    /// Start the adapter `start` built: the last step of startup. Later failures are retried.
    /// Returns what the adapter says of how a flight application on this machine reaches it
    /// (`Adapter::app_arguments`).
    pub fn start_link(&self) -> Result<Option<Vec<String>>> {
        if self.config.read_only {
            return Ok(None);
        }
        let (plugin, factory) = self.registry.adapters[&self.config.comm].clone();
        let options = self.config.plugin_config(&self.registry, &plugin).unwrap_or_default();
        let built = self.adapter.lock().unwrap_or_else(|e| e.into_inner()).take();
        let adapter = built.map_or_else(|| factory(&options), Ok)?;
        let app_arguments = adapter.app_arguments();
        if let Some(warning) = adapter.warning() {
            tracing::warn!("{warning}");
            self.status.warn(&warning);
        }
        let mut first = Some(adapter);
        let task = self.link.start(
            &plugin,
            move || first.take().map_or_else(|| factory(&options), Ok),
            self.router.clone(),
            self.records.clone(),
            self.dictionary.clone(),
            ShutdownToken(self.stop.subscribe()),
        );
        self.keep(task);
        Ok(app_arguments)
    }

    fn keep(&self, task: JoinHandle<()>) {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).push(task);
    }

    /// Stop the link and the plugin tasks and wait for them, so what they publish on
    /// the way out is kept; then flush and close storage. All within 5 s (LNK-14):
    /// tasks still running after 2 s are aborted, and an error says when storage did
    /// not finish.
    /// Between the two, what plugins registered with `add_after_stop`, in the time the tasks left.
    pub async fn stop(&self) -> Result<()> {
        let began = tokio::time::Instant::now();
        self.stop.send_replace(true);
        let tasks: Vec<JoinHandle<()>> = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        let aborts: Vec<_> = tasks.iter().map(JoinHandle::abort_handle).collect();
        let joined = async {
            for task in tasks {
                let _ = task.await;
            }
        };
        if tokio::time::timeout(STOP_TASKS, joined).await.is_err() {
            tracing::warn!("plugin tasks still running after {} s are aborted", STOP_TASKS.as_secs());
            aborts.iter().for_each(|task| task.abort());
        }
        // The link task has ended: what it gave to the raw log is written, while storage closes.
        let link = self.link.clone();
        let raw_log = tokio::task::spawn_blocking(move || link.end_raw_log());
        let storage = self.registry.storages[&self.config.storage].1.clone();
        let storage_end = tokio::time::Instant::now() + STOP_STORAGE;
        let store = async {
            // The tasks have ended and what they sent on their way out is recorded. A request still open
            // must not write what would have no record: no write starts from here, and one that began
            // ends, and is recorded, before the records are closed.
            self.link.stop();
            // One that does not end is not waited for: it fails at its own time limit.
            let _ = tokio::time::timeout(Duration::from_secs(1), self.link.close()).await;
            self.records.stop().await;
        };
        let stored = tokio::time::timeout_at(storage_end, store).await;
        // The time of the plugins is what the tasks left of theirs: storage keeps its own, the stop its limit.
        let spent = match stored {
            Ok(()) => self.after_stop(&storage, began + STOP_TASKS).await,
            Err(_) => {
                for (_, after_stop) in self.registry.after_stops.iter().filter(|_| self.run_dir.is_some()) {
                    tracing::warn!("{}: the records were not stored in time", after_stop.failed);
                }
                Duration::ZERO
            }
        };
        let closed = match stored {
            Ok(()) => tokio::time::timeout_at(storage_end + spent, storage.close()).await,
            Err(late) => Err(late),
        };
        let _ = raw_log.await;
        match closed {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("storage did not close in time: records not yet written are lost");
                Err(Error::storage("storage did not close in time: records not yet written are lost"))
            }
        }
    }

    /// What plugins do with the records of the run (`Registry::add_after_stop`), all stored: until `end`,
    /// for `AFTER_STOP` at most, of which `AFTER_STOP_ENDS` is kept for work that is ended to drop what it
    /// holds. A failure is one line of the log each, never a failed stop. The time it took.
    async fn after_stop(&self, storage: &Arc<dyn Storage>, end: tokio::time::Instant) -> Duration {
        let (Some(run_dir), false) = (&self.run_dir, self.registry.after_stops.is_empty()) else {
            return Duration::ZERO;
        };
        let began = tokio::time::Instant::now();
        let end = (began + AFTER_STOP).min(end);
        for (_, after_stop) in &self.registry.after_stops {
            let Some(until) = end.checked_sub(AFTER_STOP_ENDS).filter(|until| *until > tokio::time::Instant::now())
            else {
                tracing::warn!("{}: the stop has no time for it", after_stop.failed);
                continue;
            };
            let stopped = Stopped { run_dir: run_dir.clone(), storage: storage.clone(), run: self.run.clone() };
            // A plugin that fails must not fail the stop: its panic is caught as its error is.
            let mut run = tokio::spawn((after_stop.run)(stopped));
            match tokio::time::timeout_at(until, &mut run).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => tracing::warn!("{}: {e}", after_stop.failed),
                Ok(Err(e)) => tracing::warn!("{}: {e}", after_stop.failed),
                Err(_) => {
                    tracing::warn!("{}: the stop has no more time for it", after_stop.failed);
                    // Ended where it waits: the stop goes on once it has dropped what it held.
                    run.abort();
                    let _ = tokio::time::timeout_at(end, run).await;
                }
            }
        }
        began.elapsed()
    }
}

/// The dictionary kept with the last run of the configured database: what a read-only
/// GDS displays that run with when no dictionary is given (STO-5).
pub async fn stored_dictionary(registry: &Registry, config: &Config) -> Result<Dictionary> {
    let (storage, run) = open_read_only(registry, config).await?;
    let json = storage.dictionary(run.run).await;
    storage.close().await?;
    let json = json?.ok_or_else(|| Error::Config(format!("run {} has no dictionary in the database", run.run)))?;
    let text = String::from_utf8(json).map_err(|e| Error::Config(format!("dictionary of run {}: {e}", run.run)))?;
    Dictionary::parse(&format!("run {}", run.run), &text).map_err(|e| Error::Config(e.to_string()))
}

/// Open the configured storage read-only, starting no run: the storage and its last
/// run. For offline subcommands (`CliEnv::storage`) and a read-only GDS (STO-12). The
/// caller closes the storage.
pub async fn open_read_only(registry: &Registry, config: &Config) -> Result<(Arc<dyn Storage>, RunInfo)> {
    let storage = named(&registry.storages, "storage", &config.storage)?.1.clone();
    let config = Config { read_only: true, ..config.clone() };
    let run = storage.open(&storage_config(registry, &config, None, None)).await?;
    Ok((storage, run))
}

fn storage_config(
    registry: &Registry,
    config: &Config,
    dictionary: Option<&Dictionary>,
    run_dir: Option<PathBuf>,
) -> StorageConfig {
    let plugin = registry.storages.get(&config.storage).map(|(plugin, _)| plugin.as_str()).unwrap_or_default();
    // Without a dictionary no run begins (read-only): the storage is told of none.
    let dictionary_json = dictionary.map(|d| serde_json::to_vec(&d.json).unwrap_or_default()).unwrap_or_default();
    StorageConfig {
        options: config.plugin_config(registry, plugin).unwrap_or_default(),
        kinds: registry.kinds.clone(),
        gds_version: VERSION.to_string(),
        dictionary_version: dictionary.map(|d| d.version().to_string()).unwrap_or_default(),
        dictionary_hash: Sha256::digest(&dictionary_json).iter().map(|b| format!("{b:02x}")).collect(),
        dictionary_json,
        plugins: registry.manifests.iter().map(|m| m.name.to_string()).collect(),
        database: config.database.clone(),
        run_dir,
        read_only: config.read_only,
    }
}

/// What `fprime-gk check` asks after `preflight`: the log directory and the storage that `Core::start` would
/// be refused, found without making or changing a file.
pub fn check_files(registry: &Registry, config: &Config) -> Result<()> {
    let logs = config.logs.as_ref().filter(|_| !config.read_only);
    if let Some(logs) = logs {
        check_new_dir(logs).map_err(|e| at(logs, e))?;
    }
    let storage = named(&registry.storages, "storage", &config.storage)?.1.clone();
    storage.check(&storage_config(registry, config, None, logs.cloned()))
}

fn may_add_to(dir: &std::path::Path) -> std::io::Result<()> {
    use rustix::fs::Access;
    Ok(rustix::fs::access(dir, Access::WRITE_OK | Access::EXEC_OK)?)
}

/// The error `create_dir_all(dir)` and then a file made in it would end with, when there is one.
fn check_new_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut exists = dir;
    loop {
        match exists.metadata() {
            Ok(found) if found.is_dir() => return may_add_to(exists),
            Ok(_) if exists == dir => return Err(rustix::io::Errno::EXIST.into()),
            Ok(_) => return Err(rustix::io::Errno::NOTDIR.into()),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => match exists.parent() {
                // A relative path with nothing before it: the directory the GDS is started in.
                Some(parent) if parent == std::path::Path::new("") => return may_add_to(std::path::Path::new(".")),
                Some(parent) => exists = parent,
                None => return Err(e),
            },
        }
    }
}

/// The error opening `file` to read and write, made when it is missing, would end with, when there is one.
/// For the `Storage::check` of a storage that keeps a file.
pub fn check_new_file(file: &std::path::Path) -> std::io::Result<()> {
    match file.metadata() {
        Ok(_) => std::fs::File::options().read(true).write(true).open(file).map(|_| ()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        Err(e) => match file.parent() {
            Some(parent) if parent == std::path::Path::new("") && file != parent => {
                may_add_to(std::path::Path::new("."))
            }
            Some(parent) if file != std::path::Path::new("") => parent.metadata().and_then(|_| may_add_to(parent)),
            _ => Err(e),
        },
    }
}

/// An error of the file system, with the path it is about.
fn at(path: &std::path::Path, e: std::io::Error) -> Error {
    Error::Io(std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// `<logs>/<start time>`, made unique when two runs start in the same second.
fn create_run_dir(logs: &std::path::Path) -> Result<PathBuf> {
    std::fs::create_dir_all(logs).map_err(|e| at(logs, e))?;
    let started = Timestamp::now().to_iso().replace(':', "-");
    let name = started.split('.').next().unwrap_or_default().to_string();
    for attempt in 1.. {
        let dir = logs.join(if attempt == 1 { name.clone() } else { format!("{name}-{attempt}") });
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(at(&dir, e)),
        }
    }
    unreachable!()
}

/// Remove a run directory, and `logs` with it when this run made it and nothing else is in it.
fn discard_run_dir(dir: Option<&std::path::Path>, made_logs: bool) {
    let Some(dir) = dir else { return };
    let _ = std::fs::remove_dir_all(dir);
    if let Some(logs) = dir.parent().filter(|_| made_logs) {
        let _ = std::fs::remove_dir(logs);
    }
}

/// A dictionary that differs from the previous run's is a warning, not a refusal (STO-5).
async fn warn_if_dictionary_changed(storage: &dyn Storage, run: &RunInfo, status: &Status) {
    let runs = storage.runs().await.unwrap_or_default();
    let previous = runs.iter().filter(|r| r.run < run.run).max_by_key(|r| r.run);
    if let Some(previous) = previous.filter(|p| p.dictionary_hash != run.dictionary_hash) {
        let message = format!(
            "the dictionary (version {}) differs from the dictionary of run {} (version {}): \
             records of earlier runs are shown as decoded at the time",
            run.dictionary_version, previous.run, previous.dictionary_version
        );
        tracing::warn!("{message}");
        status.warn(&message);
    }
}

/// Telemetry packets are decoded with the first packet set of the dictionary only.
fn warn_if_several_packet_sets(dictionary: &Dictionary, status: &Status) {
    if let [first, _, ..] = dictionary.packet_sets()[..] {
        let message = format!(
            "the dictionary has {} telemetry packet sets: packets are decoded with the first, {first}; \
             a packet of another set is a decode error, or wrong values when its size is the same",
            dictionary.packet_sets().len()
        );
        tracing::warn!("{message}");
        status.warn(&message);
    }
}

/// What `fprime-gk run` builds before it opens storage, the server or the link.
pub struct Preflight {
    /// The framing layers, outermost first, by name and built.
    pub layer_names: Vec<String>,
    pub layers: Vec<crate::link::Layer>,
    pub decoders: Vec<(String, Arc<dyn crate::Decoder>)>,
    pub encoders: Vec<Arc<dyn crate::Encoder>>,
    /// (owning plugin, handler); none for a read-only GDS, which runs none.
    pub handlers: Vec<(String, Box<dyn crate::Handler>)>,
}

/// Everything that can be refused before anything is opened: `Core::start` and `fprime-gk check` both call it,
/// so a configuration one refuses the other refuses.
pub fn preflight(registry: &Registry, config: &Config, dictionary: &Dictionary) -> Result<Preflight> {
    registry.check()?;
    config.check()?;
    config.check_plugins(registry)?;
    let decoders = registry.build_decoders(config)?;
    let encoders = registry.build_encoders(config)?;
    named(&registry.storages, "storage", &config.storage)?;
    let layer_names = framing_layers(registry, config)?;
    let mut layers = Vec::new();
    for name in &layer_names {
        let (plugin, factory) = named(&registry.framing_layers, "framing layer", name)?;
        let layer = factory(&config.plugin_config(registry, plugin)?, dictionary);
        layers.push(layer.map_err(|e| in_plugin(plugin, e))?);
    }
    named(&registry.adapters, "adapter", &config.comm)?;
    let startup = crate::Startup {
        dictionary,
        max_packet: crate::link::max_packet(&layers),
        packet_limit: crate::link::packet_limit(&layers),
    };
    for (plugin, check) in &registry.option_checks {
        check(&config.plugin_config(registry, plugin)?, &startup).map_err(|e| in_plugin(plugin, e))?;
    }
    let mut handlers = Vec::new();
    for (plugin, factory) in registry.handlers.iter().filter(|_| !config.read_only) {
        let handler = factory(&config.plugin_config(registry, plugin)?).map_err(|e| in_plugin(plugin, e))?;
        handlers.push((plugin.clone(), handler));
    }
    Ok(Preflight { layer_names, layers, decoders, encoders, handlers })
}

/// The plugin is named here, so a plugin's own message starts at the option.
fn in_plugin(plugin: &str, e: Error) -> Error {
    match e {
        Error::Config(why) => Error::Config(format!("[plugins.{plugin}] {why}")),
        other => other,
    }
}

/// The names of the framing layers in use, outermost first.
pub fn framing_layers(registry: &Registry, config: &Config) -> Result<Vec<String>> {
    let names = match config.framing_layers.is_empty() {
        true => named(&registry.framing_profiles, "framing profile", &config.framing)?.clone(),
        false => config.framing_layers.clone(),
    };
    for name in &names {
        named(&registry.framing_layers, "framing layer", name)?;
    }
    Ok(names)
}

/// The entry called `name`, or an error listing what is available.
pub fn named<'a, T>(map: &'a std::collections::BTreeMap<String, T>, what: &str, name: &str) -> Result<&'a T> {
    map.get(name).ok_or_else(|| {
        let known: Vec<_> = map.keys().map(String::as_str).collect();
        Error::Config(format!("unknown {what} \"{name}\"; available: {}", known.join(", ")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::RawLog;
    use crate::testing::FakeGds;
    use std::sync::mpsc;

    /// Writes a line once the test lets one through.
    struct Held {
        let_through: mpsc::Receiver<()>,
        written: mpsc::Sender<String>,
    }

    impl std::io::Write for Held {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            let _ = self.let_through.recv();
            let _ = self.written.send(String::from_utf8_lossy(data).into_owned());
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The stop itself ends the raw log (LNK-7): the lines queued are in the file when it returns, with the
    /// core still held by someone, as the binary holds it until the process ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_writes_the_raw_log_lines_still_queued() {
        let gds = FakeGds::start_with(&[], crate::testing::empty_dictionary(), FakeGds::config()).await.unwrap();
        let core = Arc::into_inner(gds.core).expect("the core is held once");
        let (let_through, held) = mpsc::channel();
        let (written, lines) = mpsc::channel();
        let log = RawLog::new(Held { let_through: held, written }).unwrap();
        for chunk in [[1_u8], [2], [3]] {
            log.write("recv", &chunk);
        }
        // Nothing is written yet: the file takes no line before the stop.
        assert!(lines.try_recv().is_err());
        let link = Link::with(Vec::new(), core.status.clone(), Some(log));
        let core = Arc::new(Core { link, ..core });
        let kept = core.clone();
        // The file takes lines again while the stop waits for them.
        for _ in 0..3 {
            let_through.send(()).unwrap();
        }
        core.stop().await.unwrap();
        let written: Vec<String> = lines.try_iter().collect();
        let data: Vec<&str> = written.iter().map(|line| line.split_whitespace().last().unwrap()).collect();
        assert_eq!(data, ["01", "02", "03"]);
        // The writer has ended, not only caught up: it was the stop that ended it.
        assert_eq!(lines.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        drop(kept);
    }
}
