use crate::{StorageInfo, Timestamp};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// The state of the flight link, `state` of `link` in `GET /status` and `link` of a `gk.status` record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LinkState {
    #[default]
    Disconnected,
    Connected,
    /// Switched off (`POST /link`), or the GDS is read-only: no connection is attempted.
    Disabled,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkState::Disconnected => "disconnected",
            LinkState::Connected => "connected",
            LinkState::Disabled => "disabled",
        }
    }
}

#[derive(Default)]
struct PluginStatus {
    state: String,
    fault: Option<String>,
    counters: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Data {
    link: LinkState,
    peer: Option<String>,
    link_error: Option<String>,
    last_received: Option<Timestamp>,
    application: Option<Value>,
    storage: String,
    gap: Option<(u64, u64)>,
    unstored: u64,
    storage_info: Option<StorageInfo>,
    warnings: Vec<String>,
    counters: BTreeMap<String, u64>,
    plugins: BTreeMap<String, PluginStatus>,
}

/// Link, storage and plugin state with counters (LNK-12). Kept in memory, cheap to clone.
#[derive(Clone, Default)]
pub struct Status(Arc<Mutex<Data>>);

impl Status {
    fn with<T>(&self, f: impl FnOnce(&mut Data) -> T) -> T {
        // A poisoned lock only means a panic elsewhere; the data is still usable.
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn set_link(&self, state: LinkState, peer: Option<String>) {
        self.set_link_state(state, peer, None);
    }

    /// The link state with the reason of the last failure. True when anything changed.
    pub fn set_link_state(&self, state: LinkState, peer: Option<String>, error: Option<String>) -> bool {
        self.with(|d| {
            let changed = d.link != state || d.peer != peer || d.link_error != error;
            d.link = state;
            d.peer = peer;
            d.link_error = error;
            changed
        })
    }

    pub fn link(&self) -> LinkState {
        self.with(|d| d.link)
    }

    /// `n` bytes were read from the link now: the count, and the time of the last received data.
    pub fn received(&self, n: u64) {
        self.with(|d| {
            *d.counters.entry("bytes_received".to_string()).or_default() += n;
            d.last_received = Some(Timestamp::now());
        });
    }

    /// When bytes were last read from the link in this run; `None` before the first.
    pub fn last_received(&self) -> Option<Timestamp> {
        self.with(|d| d.last_received)
    }

    /// The flight application the GDS started runs (LNK-13).
    pub fn set_application_running(&self) {
        self.with(|d| d.application = Some(json!({"state": "running", "exit_code": null, "signal": null})));
    }

    /// The flight application the GDS started ended by itself: with an exit code, or by a signal.
    pub fn set_application_ended(&self, exit_code: Option<i32>, signal: Option<i32>) {
        self.with(|d| d.application = Some(json!({"state": "ended", "exit_code": exit_code, "signal": signal})));
    }

    pub fn set_storage(&self, state: &str) {
        self.with(|d| d.storage = state.to_string());
    }

    /// `n` more records were delivered without being stored; `gap` is the range lost since storage
    /// failed (STO-9). The range stays until the next failure, the count is of the whole run.
    pub fn add_unstored(&self, n: u64, gap: Option<(u64, u64)>) {
        self.with(|d| {
            d.unstored += n;
            d.gap = gap;
        });
    }

    /// The size of the database and the room left for it (STO-16).
    pub fn set_storage_info(&self, info: Option<StorageInfo>) {
        self.with(|d| d.storage_info = info);
    }

    /// A condition the operator should know about, shown until the GDS stops.
    /// Returns whether it is new.
    pub fn warn(&self, message: &str) -> bool {
        self.with(|d| {
            let new = !d.warnings.iter().any(|w| w == message);
            if new {
                d.warnings.push(message.to_string());
            }
            new
        })
    }

    /// Add to a core counter.
    pub fn count(&self, counter: &str, n: u64) {
        self.with(|d| *d.counters.entry(counter.to_string()).or_default() += n);
    }

    pub fn handle(&self, plugin: &str) -> StatusHandle {
        StatusHandle { status: self.clone(), plugin: plugin.to_string() }
    }

    pub fn snapshot(&self) -> Value {
        self.with(|d| {
            let plugins: BTreeMap<_, _> = d
                .plugins
                .iter()
                .map(|(name, p)| {
                    let value = json!({"state": p.state, "fault": p.fault, "counters": p.counters});
                    (name.clone(), value)
                })
                .collect();
            let (mut warnings, mut counters) = (d.warnings.clone(), d.counters.clone());
            let dropped = crate::log::dropped();
            if dropped > 0 {
                let name = crate::log::DROPPED;
                warnings.push(format!(
                    "lines of the GDS log were dropped ({name} counts them): standard error is not read, or cannot be written"
                ));
                counters.insert(name.to_string(), dropped);
            }
            json!({
                "link": {
                    "state": d.link.as_str(),
                    "peer": d.peer,
                    "error": d.link_error,
                    "last_received": d.last_received.map(Timestamp::to_iso),
                },
                "application": d.application,
                "storage": {
                    "state": d.storage,
                    "gap": d.gap.map(|(first, last)| json!({"first_seq": first.to_string(), "last_seq": last.to_string()})),
                    "unstored": d.unstored,
                    "size_bytes": d.storage_info.map(|i| i.size_bytes),
                    "free_bytes": d.storage_info.map(|i| i.free_bytes),
                    "low_space": d.storage_info.is_some_and(|i| i.low_space),
                },
                "warnings": warnings,
                "counters": counters,
                "plugins": plugins,
            })
        })
    }
}

/// One plugin's view of the status.
#[derive(Clone)]
pub struct StatusHandle {
    status: Status,
    plugin: String,
}

impl StatusHandle {
    fn with(&self, f: impl FnOnce(&mut PluginStatus)) {
        self.status.with(|d| f(d.plugins.entry(self.plugin.clone()).or_default()));
    }

    /// The link state, for a plugin that acts on it (FIL-4).
    pub fn link(&self) -> LinkState {
        self.status.link()
    }

    /// When data was last received from the flight side in this run (LNK-12).
    pub fn last_received(&self) -> Option<Timestamp> {
        self.status.last_received()
    }

    /// A condition the operator should know about: one of the warnings of the status.
    pub fn warn(&self, message: &str) {
        self.status.warn(message);
    }

    pub fn set_state(&self, state: &str) {
        self.with(|p| p.state = state.to_string());
    }

    pub fn set_fault(&self, message: &str) {
        self.with(|p| {
            p.state = "faulted".to_string();
            p.fault = Some(message.to_string());
        });
    }

    pub fn count(&self, counter: &str, n: u64) {
        self.with(|p| *p.counters.entry(counter.to_string()).or_default() += n);
    }
}
