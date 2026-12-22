use crate::{Error, KindSpec, Registry, Result};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Options of one plugin: its `[plugins.<name>]` table, then command-line values.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct PluginConfig(
    pub Map<String, Value>,
    /// The options the manifest declares secret: their values are kept out of messages (SEC-6).
    #[serde(skip)]
    Vec<String>,
);

impl PluginConfig {
    /// The option as text, whatever its type in the configuration file.
    pub fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }

    /// The option as a `T`; the error names the option. Every option with a default in the manifest has a value.
    pub fn parse<T: FromStr>(&self, name: &str) -> Result<T>
    where
        T::Err: std::fmt::Display,
    {
        self.parse_optional(name)?.ok_or_else(|| Error::Config(format!("{name}: the option has no value")))
    }

    /// As `parse`, for an option without a default: `None` when it is not given.
    pub fn parse_optional<T: FromStr>(&self, name: &str) -> Result<Option<T>>
    where
        T::Err: std::fmt::Display,
    {
        let Some(text) = self.get(name) else { return Ok(None) };
        text.parse().map(Some).map_err(|e| {
            // The error of the type may quote the value as well, so a secret gets neither.
            if self.1.iter().any(|secret| secret == name) {
                Error::Config(format!("{name}: the value is not accepted (not shown: the option is secret)"))
            } else {
                Error::Config(format!("{name}: \"{text}\" is not accepted: {e}"))
            }
        })
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.0.insert(key.to_string(), Value::String(value.into()));
    }
}

/// The merged configuration: file first, command-line options over it.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub dictionary: PathBuf,
    /// Adapter name.
    pub comm: String,
    /// Framing profile name.
    pub framing: String,
    /// Explicit layer list, outermost first; overrides `framing`.
    pub framing_layers: Vec<String>,
    /// Storage name.
    pub storage: String,
    /// Database file (STO-3); without it the storage creates `<run log directory>/gds.db`.
    pub database: Option<PathBuf>,
    /// Directory holding one log directory per run (LNK-18). `None`: no log directory,
    /// so no raw log, and the storage needs `database`.
    pub logs: Option<PathBuf>,
    /// Serve an existing database without a link and without changing the file (STO-12).
    pub read_only: bool,
    /// A storage commit that takes longer puts storage in state `failed` (STO-9).
    pub commit_timeout_ms: u64,

    /// Address of the HTTP server; local by default (SEC-1).
    pub bind: String,
    /// Names by which the server is reached besides `localhost`, a loopback address and the address of
    /// `bind`: a request whose `Host` is another name is refused.
    pub allowed_hosts: Vec<String>,
    /// Serve the network API alone: no page, no tab modules. The command-line
    /// tools and clients of the API work as with the page.
    pub no_page: bool,
    pub disabled_plugins: Vec<String>,
    /// Largest accepted request body (API-7).
    pub max_body_bytes: usize,
    pub plugins: BTreeMap<String, PluginConfig>,
    /// `[tab_order]`: tab identifier to position, over the `order` its plugin registered (lowest first).
    pub tab_order: BTreeMap<String, u32>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            dictionary: PathBuf::new(),
            comm: "tcp-server".into(),
            framing: "ccsds".into(),
            framing_layers: Vec::new(),
            storage: "sqlite".into(),
            database: None,
            logs: Some("logs".into()),
            read_only: false,
            commit_timeout_ms: 2_000,
            bind: "127.0.0.1:5000".into(),
            allowed_hosts: Vec::new(),
            no_page: false,
            disabled_plugins: Vec::new(),
            max_body_bytes: 1024 * 1024,
            plugins: BTreeMap::new(),
            tab_order: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| at(&e))?;
        toml::from_str(&text).map_err(|e| at(&e))
    }

    /// The options given for `plugin`, as given; empty when there are none.
    pub fn plugin(&self, plugin: &str) -> PluginConfig {
        self.plugins.get(plugin).cloned().unwrap_or_default()
    }

    /// The options of `plugin` as the plugin receives them: every option of its manifest
    /// that has a value or a default. Fails on a key the manifest does not declare.
    pub fn plugin_config(&self, registry: &Registry, plugin: &str) -> Result<PluginConfig> {
        let mut options = self.plugin(plugin);
        let specs = registry.manifests.iter().find(|m| m.name == plugin).map(|m| m.options.as_slice());
        let specs = specs.unwrap_or_default();
        if let Some(unknown) = options.0.keys().find(|key| !specs.iter().any(|s| s.name == key.as_str())) {
            let known: Vec<_> = specs.iter().map(|s| s.name).collect();
            return Err(Error::Config(format!(
                "[plugins.{plugin}] {unknown}: plugin \"{plugin}\" has no such option; it has: {}",
                known.join(", ")
            )));
        }
        for spec in specs {
            if let (None, Some(default)) = (options.0.get(spec.name), spec.default) {
                options.set(spec.name, default);
            }
        }
        options.1 = specs.iter().filter(|s| s.secret).map(|s| s.name.to_string()).collect();
        Ok(options)
    }

    /// Check the options of every plugin (`plugin_config`) and that each `[plugins.x]` names a plugin.
    pub fn check_plugins(&self, registry: &Registry) -> Result<()> {
        for name in self.plugins.keys() {
            if !registry.manifests.iter().any(|m| m.name == name) {
                return Err(Error::Config(format!("[plugins.{name}]: no plugin has this name")));
            }
            self.plugin_config(registry, name)?;
        }
        Ok(())
    }
}

/// What the storage plugin is opened with.
#[derive(Debug, Clone, Default)]
pub struct StorageConfig {
    pub options: PluginConfig,
    /// Every registered kind: declared fields, text fields, entities.
    pub kinds: Vec<KindSpec>,
    pub gds_version: String,
    pub dictionary_version: String,
    /// The dictionary as loaded, kept with the run (STO-4), and its SHA-256 in hexadecimal.
    pub dictionary_json: Vec<u8>,
    pub dictionary_hash: String,
    pub plugins: Vec<String>,
    /// The database file to open; `None`: `gds.db` in `run_dir` (STO-3).
    pub database: Option<PathBuf>,
    /// The log directory of this run. `None`: nothing may be written outside `database`.
    pub run_dir: Option<PathBuf>,
    /// Open without changing the store and without beginning a run (STO-12).
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_is_parsed_once_and_its_error_names_it() {
        let mut options = PluginConfig::default();
        options.set("port", "5000");
        options.set("size", "big");
        assert_eq!(options.parse::<u16>("port").unwrap(), 5000);
        assert_eq!(options.parse_optional::<u16>("absent").unwrap(), None);
        let refused = options.parse::<u32>("size").unwrap_err().to_string();
        assert!(refused.contains("size: \"big\" is not accepted"), "{refused}");
        let unset = options.parse::<u32>("absent").unwrap_err().to_string();
        assert!(unset.contains("absent: the option has no value"), "{unset}");
    }

    #[test]
    fn a_refused_secret_option_is_named_and_its_value_is_not_shown() {
        struct Keyed;
        impl crate::Plugin for Keyed {
            fn manifest(&self) -> crate::Manifest {
                let option = |name, secret| crate::OptionSpec { name, help: "", default: None, secret };
                crate::Manifest {
                    name: "keyed",
                    version: "0",
                    options: vec![option("key", true), option("level", false)],
                    ..Default::default()
                }
            }
            fn register(&self, _: &mut Registry) -> Result<()> {
                Ok(())
            }
        }
        let mut registry = Registry::default();
        registry.register(&Keyed).unwrap();
        let mut config = Config::default();
        let given = config.plugins.entry("keyed".into()).or_default();
        given.set("key", "4711-SECRET");
        given.set("level", "high");
        let options = config.plugin_config(&registry, "keyed").unwrap();

        let refused = options.parse::<u64>("key").unwrap_err().to_string();
        assert!(refused.contains("key: "), "{refused}");
        assert!(!refused.contains("4711-SECRET"), "{refused}");
        assert_eq!(options.get("key").as_deref(), Some("4711-SECRET"));
        let refused = options.parse::<u64>("level").unwrap_err().to_string();
        assert!(refused.contains("level: \"high\" is not accepted"), "{refused}");
    }
}
