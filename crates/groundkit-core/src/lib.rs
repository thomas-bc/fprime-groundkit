//! The F Prime GroundKit core: what plugins plug into.
//!
//! Records and the pipeline (number, store, broadcast), the plugin registry and its
//! conflict checks, the packet router, the uplink service, status, configuration,
//! supervised plugin tasks, the extension-point traits, and test doubles for plugins.

mod config;
mod error;
mod http;
pub mod kinds;
mod link;
mod log;
mod memory;
pub mod offline;
mod opened;
pub mod options;
mod pipeline;
mod plugin;
mod record;
mod registry;
mod router;
mod runtime;
mod status;
mod supervisor;
pub mod testing;
mod text;
mod uplink;

pub use config::{Config, PluginConfig, StorageConfig};
pub use error::{Error, Result};
pub use http::{only_members, ApiError};
pub use link::{max_packet, Link, LinkError};
pub use memory::MemoryStorage;
pub use opened::OpenedFile;
pub use pipeline::{PipelineOptions, RecordStream, Records, StreamEnd, StreamItem, RESERVE_BLOCK};
pub use plugin::*;
pub use record::*;
pub use registry::{Registry, CORE_ROUTES};

/// Version of the network API: the `v1` of its paths. A change that breaks a client raises it.
pub const API_VERSION: u32 = 1;
/// Raised with each route, parameter or field added to this version of the API, so that a client can
/// ask for what it needs; `revision` of `GET /version`.
pub const API_REVISION: u32 = 3;
/// The path every route of the API is under.
pub const API_PATH: &str = "/api/v1";
pub use router::keep_decoded;
pub use runtime::{Context, ShutdownToken};
// For the binary that runs the plugins (`fprime-gk`, `groundkit-shell`), not for a plugin: outside the versioned interface.
#[doc(hidden)]
pub use log::{finish_log, log_line, start_log};
#[doc(hidden)]
pub use router::Router;
#[doc(hidden)]
pub use runtime::{
    check_files, check_new_file, framing_layers, named, open_read_only, preflight, stored_dictionary, Core, Preflight,
};
pub use status::{LinkState, Status, StatusHandle};
pub use supervisor::{report_fault, spawn_supervised};
pub use text::{hex, print_line, unhex, visible, visible_lines};
pub use uplink::{SendError, Sent, Uplink, READ_ONLY, SEND_WITHIN};

// Third-party types that appear in the extension-point interface (CUS-11).
pub use async_trait::async_trait;
pub use groundkit_dictionary as dictionary;
pub use groundkit_dictionary::Dictionary;
pub use {axum, bytes, clap, serde_json};

/// What a plugin imports, `use groundkit_core::prelude::*;`: the extension-point traits and what they take and
/// give, records and their kinds, and the third-party crates those are written with. This is the
/// versioned interface (CUS-11); the rest of the crate root serves the stock binary and the tests.
pub mod prelude {
    pub use crate::plugin::*;
    pub use crate::record::*;
    pub use crate::{async_trait, axum, bytes, clap, kinds, serde_json};
    pub use crate::{keep_decoded, visible, visible_lines};
    pub use crate::{ApiError, Context, Dictionary, Error, PluginConfig, Records, Registry, Result};
    pub use crate::{LinkState, SendError, Sent, ShutdownToken, StatusHandle, Uplink};
    pub use crate::{RecordStream, StreamEnd, StreamItem};
}

/// Version of the extension-point interface and of the stock GDS.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// CRC-32 (ISO HDLC, as zlib): the checksum of F Prime frames, sequence, parameter and data product files.
pub fn crc32(bytes: &[u8]) -> u32 {
    const CRC32: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);
    CRC32.checksum(bytes)
}

/// End the process with status 0 on Ctrl-C (see `interrupt`), for a subcommand that prints until then. From a
/// thread of its own: `print_line` holds the caller for as long as nobody reads standard output.
pub fn exit_on_interrupt() -> std::io::Result<()> {
    let watch = || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(interrupt());
        std::process::exit(0);
    };
    std::thread::Builder::new().name("interrupt".into()).spawn(watch).map(drop)
}

/// Completes on Ctrl-C. Never completes when the process was started with SIGINT ignored (a
/// background job of a shell script): installing a handler would undo that, and `fprime-cli`
/// keeps running there. Read from `/proc/self/status`, so on Linux only.
pub async fn interrupt() {
    let ignored = std::fs::read_to_string("/proc/self/status").ok().and_then(|status| {
        let mask = status.lines().find_map(|line| line.strip_prefix("SigIgn:"))?;
        u64::from_str_radix(mask.trim(), 16).ok()
    });
    if ignored.is_some_and(|mask| mask & 0b10 != 0) {
        return std::future::pending().await;
    }
    let _ = tokio::signal::ctrl_c().await;
}
