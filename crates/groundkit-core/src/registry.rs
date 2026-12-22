use crate::record::core_kinds;
use crate::{
    AdapterFactory, AfterStop, Config, Decoder, DecoderFactory, Encoder, EncoderFactory, Error, FramingFactory,
    HandlerFactory, KindSpec, Manifest, OptionCheck, PacketMatch, Plugin, Result, Routes, Storage, Subcommand,
    UiBundle,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The options of the core: global arguments of the command line, `--<name>`.
pub const CORE_OPTIONS: &[&str] = &[
    "config",
    "dictionary",
    "comm",
    "framing",
    "storage",
    "database",
    "logs",
    "read-only",
    "bind",
    "allow-host",
    "no-page",
];

/// The options of `run` and `check` alone: an option of a plugin, `--<plugin>-<name>`, cannot be one either.
const RUN_OPTIONS: &[&str] = &["deployment", "app", "no-app", "replay", "open"];

/// The first path segment of every route the core serves under `/api/v1`: no plugin may take one as its prefix.
pub const CORE_ROUTES: &[&str] =
    &["version", "status", "dictionary", "runs", "kinds", "records", "cursor", "stream", "raw", "link"];

/// The namespaces of the record kinds of the core.
const CORE_KIND_NAMESPACES: &[&str] = &["gds.", "raw."];

/// Everything the compiled-in plugins declare, with the plugin that declared it.
/// Each `add_` call fails when the name is already taken, naming both plugins (CUS-10).
#[derive(Default)]
pub struct Registry {
    current: String,
    /// (what, name) -> owning plugin
    claims: BTreeMap<(&'static str, String), String>,
    pub manifests: Vec<Manifest>,
    pub kinds: Vec<KindSpec>,
    /// name -> (owning plugin, factory)
    pub adapters: BTreeMap<String, (String, AdapterFactory)>,
    pub framing_layers: BTreeMap<String, (String, FramingFactory)>,
    pub framing_profiles: BTreeMap<String, Vec<String>>,
    /// (owning plugin, factory): decoders are built from their plugin's options at start.
    pub decoders: Vec<(String, DecoderFactory)>,
    /// Decoders that replace the built decoder with the same match rule.
    overrides: Vec<Arc<dyn Decoder>>,
    /// (owning plugin, request kind, factory)
    pub encoders: Vec<(String, String, EncoderFactory)>,
    /// (owning plugin, factory)
    pub handlers: Vec<(String, HandlerFactory)>,
    /// name -> (owning plugin, storage)
    pub storages: BTreeMap<String, (String, Arc<dyn Storage>)>,
    /// (owning plugin, routes)
    pub routes: Vec<(String, Routes)>,
    /// (method, path under `/api/v1`, the query parameters it takes), as `add_query` declared them.
    pub queries: Vec<(axum::http::Method, String, Vec<&'static str>)>,
    pub tabs: Vec<UiBundle>,
    pub subcommands: Vec<Arc<dyn Subcommand>>,
    /// (owning plugin, check): what `run` and `check` refuse in the options of a plugin before anything starts.
    pub option_checks: Vec<(String, OptionCheck)>,
    /// (owning plugin, what it does once a run has stopped)
    pub after_stops: Vec<(String, AfterStop)>,
}

impl Registry {
    /// A registry holding only the core's own kinds.
    pub fn new() -> Self {
        let mut reg = Registry { current: "core".into(), ..Default::default() };
        for kind in core_kinds() {
            reg.add_kind(kind).expect("core kinds are distinct");
        }
        // What the core itself puts on the command line (CLI-1).
        for option in CORE_OPTIONS.iter().chain(RUN_OPTIONS) {
            reg.claim("argument", option).expect("core options are distinct");
        }
        for subcommand in ["run", "check", "skill", "help"] {
            reg.claim("subcommand", subcommand).expect("core subcommands are distinct");
        }
        // Plugin routes are served beside the core's, `/api/v1/<prefix>`.
        for route in CORE_ROUTES {
            reg.claim("route prefix", route).expect("core routes are distinct");
        }
        reg
    }

    /// Register one plugin: its name, its options, then whatever it declares.
    pub fn register(&mut self, plugin: &dyn Plugin) -> Result<()> {
        let manifest = plugin.manifest();
        self.current = manifest.name.to_string();
        self.claim("plugin", manifest.name)?;
        for option in &manifest.options {
            // The command-line name of the option (docs/plugins.md, "A plugin").
            self.claim("argument", &format!("{}-{}", manifest.name, option.name))?;
        }
        self.manifests.push(manifest);
        plugin.register(self)
    }

    fn claim(&mut self, what: &'static str, name: &str) -> Result<()> {
        let key = (what, name.to_string());
        if let Some(owner) = self.claims.get(&key) {
            return Err(Error::Conflict(format!(
                "{what} \"{name}\" is registered by both plugin \"{owner}\" and plugin \"{}\"",
                self.current
            )));
        }
        self.claims.insert(key, self.current.clone());
        Ok(())
    }

    pub fn add_kind(&mut self, kind: KindSpec) -> Result<()> {
        self.claim("record kind", &kind.id)?;
        if let Some(reserved) =
            CORE_KIND_NAMESPACES.iter().find(|ns| self.current != "core" && kind.id.starts_with(**ns))
        {
            return Err(Error::Conflict(format!(
                "record kind \"{}\" of plugin \"{}\" is in the namespace \"{reserved}\" of the core",
                kind.id, self.current
            )));
        }
        self.kinds.push(kind);
        Ok(())
    }

    pub fn add_adapter(&mut self, name: &str, factory: AdapterFactory) -> Result<()> {
        self.claim("adapter", name)?;
        self.adapters.insert(name.to_string(), (self.current.clone(), factory));
        Ok(())
    }

    /// A framing layer, built at start from the options of its plugin and the dictionary.
    pub fn add_framing_layer(&mut self, name: &str, factory: FramingFactory) -> Result<()> {
        self.claim("framing layer", name)?;
        self.framing_layers.insert(name.to_string(), (self.current.clone(), factory));
        Ok(())
    }

    /// A profile is data: a name and layer names, outermost (nearest the link) first.
    pub fn add_framing_profile(&mut self, name: &str, layers: &[&str]) -> Result<()> {
        self.claim("framing profile", name)?;
        let layers = layers.iter().map(|l| l.to_string()).collect();
        self.framing_profiles.insert(name.to_string(), layers);
        Ok(())
    }

    /// A decoder, built at start from the options of its plugin (a decoder bound to an
    /// application identifier, for example). Its match rule is known only then, so the
    /// ambiguity check runs in `build_decoders`.
    pub fn add_decoder(&mut self, factory: DecoderFactory) -> Result<()> {
        self.decoders.push((self.current.clone(), factory));
        Ok(())
    }

    /// Build every decoder from `config` and apply the overrides. Fails when two decoders
    /// can match the same packet with equal precedence, naming both plugins, or when an
    /// override replaces nothing. `Core::start` and `fprime-gk check` call it.
    pub fn build_decoders(&self, config: &Config) -> Result<Vec<(String, Arc<dyn Decoder>)>> {
        let mut decoders: Vec<(String, Arc<dyn Decoder>)> = Vec::new();
        for (plugin, factory) in &self.decoders {
            let decoder: Arc<dyn Decoder> = Arc::from(factory(&config.plugin_config(self, plugin)?)?);
            let rule = decoder.matches();
            if let Some((owner, _)) = decoders.iter().find(|(_, other)| ambiguous(&rule, &other.matches())) {
                return Err(Error::Conflict(format!(
                    "decoder match rule {rule:?} is registered by both plugin \"{owner}\" and plugin \"{plugin}\""
                )));
            }
            decoders.push((plugin.clone(), decoder));
        }
        for decoder in &self.overrides {
            let rule = decoder.matches();
            match decoders.iter_mut().find(|(_, d)| d.matches() == rule) {
                Some(slot) => slot.1 = decoder.clone(),
                None => {
                    let message = format!("override_decoder: no decoder is registered with match rule {rule:?}");
                    return Err(Error::Config(message));
                }
            }
        }
        Ok(decoders)
    }

    /// Replace the built decoder that has the same match rule (`Gds::override_decoder`);
    /// checked in `build_decoders`.
    pub fn override_decoder(&mut self, decoder: Arc<dyn Decoder>) {
        self.overrides.push(decoder);
    }

    /// The encoder of one request kind, built at start from the options of its plugin.
    pub fn add_encoder(&mut self, request_kind: &str, factory: EncoderFactory) -> Result<()> {
        self.claim("request kind", request_kind)?;
        self.encoders.push((self.current.clone(), request_kind.to_string(), factory));
        Ok(())
    }

    /// Build every encoder from `config`. Fails when an encoder serves another request
    /// kind than it was registered for.
    pub fn build_encoders(&self, config: &Config) -> Result<Vec<Arc<dyn Encoder>>> {
        let mut encoders = Vec::new();
        for (plugin, request_kind, factory) in &self.encoders {
            let encoder: Arc<dyn Encoder> = Arc::from(factory(&config.plugin_config(self, plugin)?)?);
            if encoder.request_kind() != request_kind {
                return Err(Error::Config(format!(
                    "plugin \"{plugin}\" registered an encoder for \"{request_kind}\" that serves \"{}\"",
                    encoder.request_kind()
                )));
            }
            encoders.push(encoder);
        }
        Ok(encoders)
    }

    pub fn add_handler(&mut self, factory: HandlerFactory) -> Result<()> {
        self.handlers.push((self.current.clone(), factory));
        Ok(())
    }

    pub fn add_storage(&mut self, name: &str, storage: Arc<dyn Storage>) -> Result<()> {
        self.claim("storage", name)?;
        self.storages.insert(name.to_string(), (self.current.clone(), storage));
        Ok(())
    }

    /// Routes under `/api/v1/<prefix>`. The prefix is one path segment of lower-case letters, digits and `-`.
    pub fn add_routes(&mut self, routes: Routes) -> Result<()> {
        let segment = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if routes.prefix.is_empty() || !routes.prefix.chars().all(segment) {
            return Err(Error::Config(format!(
                "route prefix \"{}\" of plugin \"{}\" is not one path segment of a-z, 0-9 and -",
                routes.prefix, self.current
            )));
        }
        self.claim("route prefix", routes.prefix)?;
        self.routes.push((self.current.clone(), routes));
        Ok(())
    }

    /// The query parameters of a route of this plugin, `path` as its router writes it under `/api/v1`
    /// (`/notes/{id}`); any other parameter is answered 400, and an undeclared route takes none.
    pub fn add_query(&mut self, method: axum::http::Method, path: &str, names: &[&'static str]) -> Result<()> {
        let prefix = path.strip_prefix('/').and_then(|rest| rest.split('/').next()).unwrap_or_default();
        if !self.routes.iter().any(|(plugin, routes)| *plugin == self.current && routes.prefix == prefix) {
            return Err(Error::Config(format!(
                "query parameters of {method} {path}: plugin \"{}\" registered no routes under \"/{prefix}\"",
                self.current
            )));
        }
        let path = path.trim_end_matches('/').to_string();
        if self.queries.iter().any(|(m, p, _)| *m == method && *p == path) {
            return Err(Error::Config(format!("query parameters of {method} {path} are declared twice")));
        }
        self.queries.push((method, path, names.to_vec()));
        Ok(())
    }

    pub fn add_tab(&mut self, tab: UiBundle) -> Result<()> {
        self.claim("tab", tab.tab_id)?;
        self.tabs.push(tab);
        Ok(())
    }

    /// A check of the options of the plugin, run by `fprime-gk run` and `fprime-gk check` alike before anything is
    /// opened: every value the plugin would refuse or ignore later is refused here.
    pub fn add_option_check(&mut self, check: OptionCheck) {
        self.option_checks.push((self.current.clone(), check));
    }

    /// What the plugin does with the records of a run that stops in order and has a log directory (never
    /// read-only): called once the last record is stored, before the storage closes, with the time the plugin
    /// tasks left of their 2 s, 1 s at most. A failure, or the time being up, is one line of the log; the
    /// stop does not fail and takes no longer than without. Nothing is called when the GDS is killed.
    pub fn add_after_stop(&mut self, after_stop: AfterStop) {
        self.after_stops.push((self.current.clone(), after_stop));
    }

    pub fn add_subcommand(&mut self, subcommand: Arc<dyn Subcommand>) -> Result<()> {
        self.claim("subcommand", subcommand.command().get_name())?;
        self.subcommands.push(subcommand);
        Ok(())
    }

    /// Checks that need every plugin registered: required kinds and routes, and profile layers.
    pub fn check(&self) -> Result<()> {
        for manifest in &self.manifests {
            for kind in &manifest.requires_kinds {
                if !self.kinds.iter().any(|k| k.id == *kind) {
                    return Err(Error::Config(format!(
                        "plugin \"{}\" requires record kind \"{kind}\", which no plugin registers",
                        manifest.name
                    )));
                }
            }
            for prefix in &manifest.requires_routes {
                if !self.routes.iter().any(|(_, routes)| routes.prefix == *prefix) {
                    return Err(Error::Config(format!(
                        "plugin \"{}\" requires the routes \"{prefix}\", which no plugin registers",
                        manifest.name
                    )));
                }
            }
        }
        for (profile, layers) in &self.framing_profiles {
            if let Some(missing) = layers.iter().find(|l| !self.framing_layers.contains_key(*l)) {
                return Err(Error::Config(format!(
                    "framing profile \"{profile}\" names layer \"{missing}\", which no plugin registers"
                )));
            }
        }
        Ok(())
    }
}

/// Two rules are ambiguous when one packet can match both and neither takes precedence:
/// same number of metadata conditions, compatible packet types, and no metadata key
/// on which they require different values.
fn ambiguous(a: &PacketMatch, b: &PacketMatch) -> bool {
    let types_overlap = match (a.packet_type, b.packet_type) {
        (Some(x), Some(y)) => x == y,
        (None, None) => true,
        // One with a type and one without differ in precedence.
        _ => return false,
    };
    let meta_overlap = a.meta.iter().all(|(key, value)| b.meta.iter().all(|(k, v)| k != key || v == value));
    a.meta.len() == b.meta.len() && types_overlap && meta_overlap
}
