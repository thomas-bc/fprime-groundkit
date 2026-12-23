use crate::{Error, KindSpec, Registry, Result};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Options of one plugin: its `[plugins.<name>]` table, then command-line values.
#[derive(Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct PluginConfig(
    pub Map<String, Value>,
    /// The options the manifest declares secret, once known: their values are kept out of messages (SEC-6).
    #[serde(skip)]
    Option<Vec<String>>,
);

/// A value is shown only when the manifest is known and does not declare the option secret.
impl std::fmt::Debug for PluginConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut map = f.debug_map();
        for (name, value) in &self.0 {
            match &self.1 {
                Some(_) if !self.is_secret(name) => map.entry(name, value),
                _ => map.entry(name, &format_args!("<set>")),
            };
        }
        map.finish()
    }
}

/// The one key of the table a date of a TOML file is kept as.
const TOML_DATE: &str = "$__toml_private_datetime";

impl PluginConfig {
    fn is_secret(&self, name: &str) -> bool {
        self.1.iter().flatten().any(|secret| secret == name)
    }

    /// The option as text, whatever its type in the configuration file.
    pub fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).map(|v| match v {
            Value::String(s) => s.clone(),
            // A date of the file, as it is written there.
            Value::Object(date) if date.len() == 1 && date.contains_key(TOML_DATE) => {
                date[TOML_DATE].as_str().unwrap_or_default().to_string()
            }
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
            if self.is_secret(name) {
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
    /// Database file (STO-3); without it the storage creates `<run log directory>/gk-run.db`.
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
    /// Read the file. An error of syntax shows its line unless the line may hold a secret option of `registry` (SEC-6).
    pub fn load(path: &Path, registry: &Registry) -> Result<Config> {
        let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| at(&e))?;
        toml::from_str(&text).map_err(|e| at(&syntax_error(&text, &e, registry)))
    }

    /// Refuse a value of a key of the file with which no GDS works.
    pub fn check(&self) -> Result<()> {
        // Every commit would be over its limit: records delivered and not stored (STO-9).
        if self.commit_timeout_ms == 0 {
            return Err(Error::Config("commit_timeout_ms = 0: a time in milliseconds, 1 or more".into()));
        }
        Ok(())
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
        // `nan` and `inf` of the file are kept as no value at all: said here, not as "null" by the option.
        if let Some((name, _)) = options.0.iter().find(|(_, value)| value.is_null()) {
            return Err(Error::Config(format!("[plugins.{plugin}] {name}: nan and inf are not values of an option")));
        }
        for spec in specs {
            if let (None, Some(default)) = (options.0.get(spec.name), spec.default) {
                options.set(spec.name, default);
            }
        }
        options.1 = Some(specs.iter().filter(|s| s.secret).map(|s| s.name.to_string()).collect());
        Ok(options)
    }

    /// Check the options of every plugin (`plugin_config`) and that each `[plugins.x]` names a plugin.
    pub fn check_plugins(&self, registry: &Registry) -> Result<()> {
        for name in self.plugins.keys() {
            if !registry.manifests.iter().any(|m| m.name == name) {
                // Its options stay on the command line, which is built before the file is read.
                let why = match self.disabled_plugins.contains(name) {
                    true => format!("an option of plugin \"{name}\" is set and the plugin is in disabled_plugins"),
                    false => format!("[plugins.{name}]: no plugin has this name"),
                };
                return Err(Error::Config(why));
            }
            self.plugin_config(registry, name)?;
        }
        Ok(())
    }
}

/// The message of the TOML parser, which quotes the line of the error; without the line when it may hold a secret.
fn syntax_error(text: &str, error: &toml::de::Error, registry: &Registry) -> String {
    let Some(span) = error.span() else { return error.message().to_string() };
    let shown = error.to_string();
    let line = text[..span.start.min(text.len())].matches('\n').count() + 1;
    // "TOML parse error at line 2, column 7", as the parser counts them.
    let place = shown.lines().next().unwrap_or_default();
    if !may_hold_secret(text, line, registry) {
        // On one line, as every message of the command line is: the parser draws the line and a mark under it.
        let source = text.lines().nth(line - 1).unwrap_or_default().trim();
        return format!("{place}: {}, in `{source}`", error.message());
    }
    // An error of type quotes the value ("invalid type: string \"..\", expected a map"); one of syntax does not.
    let message = match (error.message().split_once(": "), error.message().rsplit_once(", expected")) {
        (Some((problem @ ("invalid type" | "invalid value" | "invalid length"), _)), Some((_, expected))) => {
            format!("{problem}, expected{expected}")
        }
        (Some(("invalid type" | "invalid value" | "invalid length", _)), None) => "the value is not accepted".into(),
        _ => error.message().to_string(),
    };
    format!("{place}: {message} (the line is not shown: it may hold a secret option)")
}

/// Whether line `line` (from 1) of a file that does not parse may hold the value of a secret option.
/// It may when it or a line above assigns a key named as a secret option, or names `plugins`
/// other than as the header `[plugins.<name>]` of a plugin that has no secret option.
fn may_hold_secret(text: &str, line: usize, registry: &Registry) -> bool {
    let secrets: Vec<&str> =
        registry.manifests.iter().flat_map(|m| &m.options).filter(|o| o.secret).map(|o| o.name).collect();
    let without_secret =
        |plugin: &str| registry.manifests.iter().any(|m| m.name == plugin && !m.options.iter().any(|o| o.secret));
    let bare = |key: &str| key.trim().trim_matches(['"', '\'']).trim().to_string();
    !secrets.is_empty()
        && text.lines().take(line).any(|l| {
            let key = l.split_once('=').map(|(key, _)| bare(key.rsplit('.').next().unwrap_or(key)));
            let header = l.trim().strip_prefix("[plugins.").and_then(|rest| rest.strip_suffix(']'));
            key.is_some_and(|key| secrets.contains(&key.as_str()))
                || (l.contains("plugins") && !header.is_some_and(without_secret))
        })
}

/// What the storage plugin is opened with.
#[derive(Debug, Clone, Default)]
pub struct StorageConfig {
    pub options: PluginConfig,
    /// Every registered kind: declared fields, text fields, entities.
    pub kinds: Vec<KindSpec>,
    pub gk_version: String,
    pub dictionary_version: String,
    /// The dictionary as loaded, kept with the run (STO-4), and its SHA-256 in hexadecimal.
    pub dictionary_json: Vec<u8>,
    pub dictionary_hash: String,
    pub plugins: Vec<String>,
    /// The database file to open; `None`: `gk-run.db` in `run_dir` (STO-3).
    pub database: Option<PathBuf>,
    /// The log directory of this run. `None`: nothing may be written outside `database`.
    pub run_dir: Option<PathBuf>,
    /// Open without changing the store and without beginning a run (STO-12).
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin with a secret option, `key`, and one that is not, `level`.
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

    /// A plugin without a secret option.
    struct Plain;
    impl crate::Plugin for Plain {
        fn manifest(&self) -> crate::Manifest {
            let level = crate::OptionSpec { name: "level", help: "", default: None, secret: false };
            crate::Manifest { name: "plain", version: "0", options: vec![level], ..Default::default() }
        }
        fn register(&self, _: &mut Registry) -> Result<()> {
            Ok(())
        }
    }

    fn registry() -> Registry {
        let mut registry = Registry::default();
        registry.register(&Keyed).unwrap();
        registry.register(&Plain).unwrap();
        registry
    }

    /// What `Config::load` says of a file with this text.
    fn refused(text: &str) -> String {
        let error = toml::from_str::<Config>(text).expect_err(text);
        syntax_error(text, &error, &registry())
    }

    #[test]
    fn a_syntax_error_shows_its_line_unless_the_line_may_hold_a_secret() {
        // Every way found to make the parser quote a value: none is shown, the place is.
        for (text, place) in [
            ("[plugins.keyed]\nkey = \"4711-SECRET\n", "line 2, column 19: invalid basic string"),
            ("[plugins.keyed]\nkey = 4711-SECRET\n", "line 2, column 7: "),
            ("[plugins.keyed]\nkey = \"4711-SECRET\" x\n", "line 2, column 21: "),
            ("[plugins.keyed]\nkey = \"\"\"\n4711-SECRET\nmore\n", "line 4, column 6: "),
            ("[plugins.keyed]\nlevel = 1\n\n[tab_order]\n4711-SECRET\n", "line 5, column 12: "),
            ("[ plugins.keyed ]\nkey = '4711-SECRET\n", "line 2, column 19: "),
            ("plugins.keyed.key = \"4711-SECRET\n", "line 1, column 33: "),
            ("[plugins]\nkeyed = \"4711-SECRET\"\n", "line 2, column 9: invalid type, expected a map"),
            ("[plugins.keyd]\nkey = \"4711-SECRET\n", "line 2, column 19: "),
            ("[plugin.keyed]\nkey = \"4711-SECRET\n", "line 2, column 19: "),
            ("[plugin.keyed]\n\"key\" = \"\"\"\n4711-SECRET\"\"\" x\n", "line 3, column 16: "),
        ] {
            let message = refused(text);
            assert!(!message.contains("4711") && !message.contains("SECRET"), "{text}: {message}");
            assert!(message.contains(place), "{text}: {message}");
            assert!(message.contains("the line is not shown"), "{text}: {message}");
        }
        // Elsewhere the message of the parser is kept, with the line.
        for text in [
            "comm = \"tcp\nframing = \"fprime\"\n",
            "comm = \"tcp\"\n\n[plugins.plain]\nlevel = \"high\n\n[plugins.keyed]\nkey = \"4711-SECRET\"\n",
            "[tab_order]\nevents = 1 x\n\n[plugins.keyed]\nkey = \"4711-SECRET\"\n",
        ] {
            let error = toml::from_str::<Config>(text).expect_err(text);
            let message = refused(text);
            assert_eq!(message, shown(text, &error), "{text}");
            assert!(!message.contains('\n') && !message.contains("4711-SECRET"), "{text}: {message}");
        }
        // Without a secret option in the binary every line is shown.
        let mut plain = Registry::default();
        plain.register(&Plain).unwrap();
        let text = "[plugins.keyed]\nkey = \"4711\n";
        let error = toml::from_str::<Config>(text).expect_err(text);
        assert_eq!(syntax_error(text, &error, &plain), shown(text, &error));
        assert!(shown(text, &error).ends_with("column 12: invalid basic string, expected `\"`, in `key = \"4711`"));
    }

    /// The place and the message of the parser, then the line it names.
    fn shown(text: &str, error: &toml::de::Error) -> String {
        let all = error.to_string();
        let place = all.lines().next().unwrap();
        let line: usize = place.split(['e', ',']).rev().nth(1).unwrap().trim().parse().unwrap();
        format!("{place}: {}, in `{}`", error.message(), text.lines().nth(line - 1).unwrap().trim())
    }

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
        let registry = registry();
        let mut config = Config::default();
        let given = config.plugins.entry("keyed".into()).or_default();
        given.set("key", "4711-SECRET");
        given.set("level", "high");
        let options = config.plugin_config(&registry, "keyed").unwrap();

        let refused = options.parse::<u64>("key").unwrap_err().to_string();
        assert!(refused.contains("key: "), "{refused}");
        assert!(!refused.contains("4711-SECRET"), "{refused}");
        assert_eq!(options.get("key").as_deref(), Some("4711-SECRET"));
        // Debug shows a value only once the manifest says the option is not secret.
        assert_eq!(format!("{options:?}"), r#"{"key": <set>, "level": String("high")}"#);
        assert_eq!(format!("{:?}", config.plugins["keyed"]), r#"{"key": <set>, "level": <set>}"#);
        assert!(!format!("{config:?}").contains("4711-SECRET"));
        let refused = options.parse::<u64>("level").unwrap_err().to_string();
        assert!(refused.contains("level: \"high\" is not accepted"), "{refused}");
    }
}
