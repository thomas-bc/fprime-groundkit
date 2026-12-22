//! F Prime data products (docs/user-guide.md, "Data products"; CLI-5).
//!
//! - `decode`, `validate`: the decoder and validator, a library usable without a GDS.
//!   The decoded values are those of `fprime-dp` (`tests/dp/README.md`).
//! - `fprime-gk dp decode` and `fprime-gk dp validate`: the same command line as `fprime-dp`.
//! - Kind `fprime.data_product`: one entity per product found in the watched
//!   directory, with its header fields and validation result.
//! - Routes under `/api/v1/data-products` and the Data Products tab.

mod cli;
pub mod decode;
mod index;
pub mod json;
pub mod types;
pub mod validate;

pub use decode::{decode, DecodeOptions, Decoded, DpError};
pub use index::{Index, Options, KIND};
pub use types::DpDictionary;

use groundkit_core::{Manifest, OptionSpec, Plugin, Registry, Result, UiBundle};
use std::sync::Arc;

pub const PLUGIN: &str = "data-products";

/// Option names; each is also the command-line flag.
pub const OPTION_DIR: &str = "dir";
pub const OPTION_SETTLE_MS: &str = "settle-ms";
pub const OPTION_MAX_BYTES: &str = "max-bytes";
pub const OPTION_MAX_RECORDS: &str = "max-records";

const FILES: &[(&str, &[u8])] = &[("data-products.js", include_bytes!("../ui/data-products.js"))];

pub struct DataProductsPlugin;

impl Plugin for DataProductsPlugin {
    fn manifest(&self) -> Manifest {
        let option = |name, help, default| OptionSpec { name, help, default, secret: false };
        Manifest {
            name: PLUGIN,
            version: env!("CARGO_PKG_VERSION"),
            options: vec![
                option(OPTION_DIR, "Directory watched for data product files (*.fdp, *.fdp.<n>)", None),
                option(OPTION_SETTLE_MS, "Time a file must keep its size before it is indexed, in ms", Some("2000")),
                option(OPTION_MAX_BYTES, "Largest data product read, in bytes", Some("268435456")),
                option(OPTION_MAX_RECORDS, "Most records decoded from one data product", Some("100000")),
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_option_check(Arc::new(|config, _| Options::from_config(config).map(|_| ())));
        reg.add_kind(index::kind())?;
        reg.add_handler(Arc::new(|config| Ok(Box::new(index::Indexer::new(Options::from_config(config)?)))))?;
        reg.add_routes(index::routes())?;
        for path in ["/data-products/{hash}", "/data-products/{hash}/export"] {
            reg.add_query(groundkit_core::axum::http::Method::GET, path, &["decompress"])?;
        }
        reg.add_tab(UiBundle {
            tab_id: PLUGIN,
            title: Some("Data Products"),
            order: 110,
            module: "data-products.js",
            files: FILES,
        })?;
        reg.add_subcommand(Arc::new(cli::DpCommand))
    }
}

/// An I/O error as Python words it: `[Errno 2] No such file or directory: 'path'`.
pub(crate) fn io_error(e: &std::io::Error, path: &str) -> String {
    let text = e.to_string();
    let reason = text.split(" (os error").next().unwrap_or(&text);
    match e.raw_os_error() {
        Some(code) => format!("[Errno {code}] {reason}: '{path}'"),
        None => format!("{reason}: '{path}'"),
    }
}
