//! Composition of a GDS binary (docs/plugins.md, "A project binary"):
//!
//! ```no_run
//! fn main() -> std::process::ExitCode {
//!     groundkit::Gds::builder().with_defaults().without("channels").run()
//! }
//! ```
//!
//! A project binary lists its plugins here; nothing is loaded at run time (CUS-1).

mod cli;
mod gds_yml;
mod launch;

use groundkit_core::{Decoder, Error, Plugin, Registry, Result};
use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;

pub use groundkit_core as core;

/// The plugins of the stock binary.
pub fn default_plugins() -> Vec<Box<dyn Plugin>> {
    // One line per plugin.
    vec![
        Box::new(groundkit_storage_sqlite::SqliteStoragePlugin),
        Box::new(groundkit_storage_memory::MemoryStoragePlugin),
        Box::new(groundkit_comm_tcp::TcpPlugin),
        Box::new(groundkit_comm_uart::UartPlugin),
        Box::new(groundkit_comm_udp::UdpPlugin),
        Box::new(groundkit_framing_fprime::FprimeFramingPlugin),
        Box::new(groundkit_framing_ccsds::CcsdsFramingPlugin),
        Box::new(groundkit_events::EventsPlugin),
        Box::new(groundkit_channels::ChannelsPlugin),
        Box::new(groundkit_commands::CommandsPlugin),
        Box::new(groundkit_online::OnlinePlugin),
        #[cfg(feature = "repl")]
        Box::new(groundkit_repl::ReplPlugin),
        Box::new(groundkit_files::FilesPlugin::default()),
        Box::new(groundkit_sequences::SequencesPlugin),
        Box::new(groundkit_params::ParamsPlugin),
        Box::new(groundkit_dictionary_tab::DictionaryTabPlugin),
        Box::new(groundkit_logs::LogsPlugin),
        Box::new(groundkit_charts::ChartsPlugin),
        Box::new(groundkit_dashboard::DashboardPlugin),
        Box::new(groundkit_advanced::AdvancedPlugin),
        Box::new(groundkit_data_products::DataProductsPlugin),
    ]
}

/// Gives the reader of standard error 1 s to take the last lines of the log.
struct FinishLog;

impl Drop for FinishLog {
    fn drop(&mut self) {
        groundkit_core::finish_log(std::time::Duration::from_secs(1));
    }
}

pub struct Gds;

impl Gds {
    pub fn builder() -> GdsBuilder {
        GdsBuilder { plugins: Vec::new(), overrides: Vec::new(), problems: Vec::new() }
    }
}

pub struct GdsBuilder {
    plugins: Vec<Box<dyn Plugin>>,
    overrides: Vec<Arc<dyn Decoder>>,
    /// Mistakes in the composition, reported when the binary starts.
    problems: Vec<String>,
}

impl GdsBuilder {
    /// Add all default plugins.
    pub fn with_defaults(mut self) -> Self {
        self.plugins.extend(default_plugins());
        self
    }

    /// Add one plugin.
    pub fn with(mut self, plugin: impl Plugin) -> Self {
        self.plugins.push(Box::new(plugin));
        self
    }

    /// Omit the plugin called `name`.
    pub fn without(mut self, name: &str) -> Self {
        match self.position(name) {
            Some(index) => drop(self.plugins.remove(index)),
            None => self.problems.push(format!("without(\"{name}\"): no such plugin")),
        }
        self
    }

    /// Put `plugin` in the place of the plugin called `name`.
    pub fn replace(mut self, name: &str, plugin: impl Plugin) -> Self {
        match self.position(name) {
            Some(index) => self.plugins[index] = Box::new(plugin),
            None => self.problems.push(format!("replace(\"{name}\"): no such plugin")),
        }
        self
    }

    /// Use `decoder` instead of the registered decoder with the same match rule.
    pub fn override_decoder(mut self, decoder: impl Decoder + 'static) -> Self {
        self.overrides.push(Arc::new(decoder));
        self
    }

    /// Run the command line of this process.
    pub fn run(self) -> ExitCode {
        self.run_from(std::env::args_os())
    }

    /// Run the given command line; `args[0]` is the program name.
    pub fn run_from<I, T>(self, args: I) -> ExitCode
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        // Also when a panic ends the command: its text is in the log.
        let _last_lines = FinishLog;
        match cli::run(&self, args.into_iter().map(Into::into).collect()) {
            Ok(code) => code,
            Err(e) => {
                groundkit_core::err!("error: {e}");
                ExitCode::FAILURE
            }
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.plugins.iter().position(|p| p.manifest().name == name)
    }

    /// The plugin that registers the subcommand `name`, disabled or not.
    fn subcommand_owner(&self, name: &str) -> Option<&'static str> {
        let registers = |plugin: &dyn Plugin| {
            let mut alone = Registry::new();
            let _ = alone.register(plugin);
            alone.subcommands.iter().any(|s| s.command().get_name() == name)
        };
        self.plugins.iter().find(|plugin| registers(plugin.as_ref())).map(|plugin| plugin.manifest().name)
    }

    /// Register every plugin not in `disabled`, note the overrides and check for
    /// conflicts (CUS-10). Decoders are built, and their match rules checked, when the
    /// configuration is known (`Registry::build_decoders`). No I/O happens here.
    fn registry(&self, disabled: &[String]) -> Result<Registry> {
        if let Some(problem) = self.problems.first() {
            return Err(Error::Config(problem.clone()));
        }
        if let Some(unknown) = disabled.iter().find(|name| self.position(name).is_none()) {
            return Err(Error::Config(format!("disabled_plugins: no plugin is called \"{unknown}\"")));
        }
        let mut registry = Registry::new();
        for plugin in &self.plugins {
            if !disabled.iter().any(|name| name == plugin.manifest().name) {
                registry.register(plugin.as_ref())?;
            }
        }
        for decoder in &self.overrides {
            registry.override_decoder(decoder.clone());
        }
        registry.check()?;
        Ok(registry)
    }
}
