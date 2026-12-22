//! The command line: `run`, `check`, `skill` and the subcommands of the plugins (docs/user-guide.md).

use crate::launch::{App, Deployment};
use crate::GdsBuilder;
use clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::{ApiClient, CliEnv, Config, Core, Dictionary, Error, Registry, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Used when no `--config` is given and the file exists (CLI-1).
const DEFAULT_CONFIG: &str = "fprime-gk.toml";

/// What `fprime-gk skill` prints: the one text on operating a GDS, for an AI agent (CLI-7).
const SKILL: &str = include_str!("../../../.agents/skills/fprime-groundkit/SKILL.md");

/// Core options that take a value: (name, help). Each is also a key of the
/// configuration file. With `config` and `read-only` they are `groundkit_core::CORE_OPTIONS`,
/// global arguments accepted before or after any subcommand.
const OPTIONS: [(&str, &str); 8] = [
    ("dictionary", "Path of the F Prime JSON dictionary"),
    ("comm", "Communication adapter"),
    ("framing", "Framing profile; used instead of `framing_layers` of the configuration file"),
    ("storage", "Storage"),
    ("database", "Database file of the storage [default: one per log directory]"),
    ("logs", "Directory that receives one log directory per run"),
    ("allow-host", "Names the server is reached by besides localhost and its address, separated by commas"),
    ("bind", "Address of the HTTP server"),
];

/// The argument of option `name` of `plugin`: `--<plugin>-<name>`.
fn option_name(plugin: &str, name: &str) -> String {
    format!("{plugin}-{name}")
}

/// The error of the command line with the control characters of the arguments written out: the error
/// of the same command line with each argument made visible first, since the message of clap has line
/// ends of its own that an argument must not add to.
fn shown_arguments(registry: &Registry, given: &[OsString], error: clap::Error) -> clap::Error {
    if !error.use_stderr() {
        return error;
    }
    let shown = |arg: &OsString| OsString::from(groundkit_core::visible(&arg.to_string_lossy()).into_owned());
    let args: Vec<OsString> = given.iter().map(shown).collect();
    match command(registry).try_get_matches_from(args.clone()) {
        Err(again) => dash_value_tip(registry, &args, again),
        // Not the same refusal once visible: the first line of the message alone, on one line.
        _ => {
            let text = error.to_string();
            let line = groundkit_core::visible(text.lines().next().unwrap_or_default()).into_owned();
            command(registry).error(error.kind(), line.trim_start_matches("error: "))
        }
    }
}

/// The refusal of an argument that starts with a dash, with a tip that works when the argument was meant as
/// a value of `--arguments` before it: `--arguments=VALUE`. The tip of clap, `-- VALUE`, gives the value to
/// a positional argument. The tip is given only when the command line it names is accepted.
fn dash_value_tip(registry: &Registry, args: &[OsString], mut error: clap::Error) -> clap::Error {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let invalid = match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(invalid)) if error.kind() == ErrorKind::UnknownArgument => invalid.clone(),
        _ => return error,
    };
    let Some(at) = args.iter().position(|arg| arg.to_str() == Some(&invalid)) else { return error };
    // The last option before it; a value between them may start with a dash too, as a negative number does.
    let before = args[..at].iter().rev().filter_map(|arg| arg.to_str()).find(|arg| arg.starts_with("--"));
    let option = before.map(|arg| arg.split('=').next().unwrap_or(arg));
    let Some(option) = option.filter(|option| *option == "--arguments") else { return error };
    let mut advised = args.to_vec();
    advised[at] = format!("{option}={invalid}").into();
    if command(registry).try_get_matches_from(advised).is_ok() {
        let tip = format!("to pass '{invalid}' as a value, use '{option}={invalid}'");
        error.insert(ContextKind::Suggested, ContextValue::StyledStrs(vec![tip.into()]));
    }
    error
}

/// The log for `tracing`: one line per write, its control characters written out.
#[derive(Clone, Copy)]
struct VisibleLog;

impl std::io::Write for VisibleLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let (line, end) = match text.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (&*text, ""),
        };
        groundkit_core::log_line(format!("{}{end}", groundkit_core::visible(line)));
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn run(builder: &GdsBuilder, args: Vec<OsString>) -> Result<ExitCode> {
    // Registration comes first: a conflict stops every command, and the plugins'
    // options and subcommands are part of the command line.
    let registry = builder.registry(&[])?;
    let given = args.clone();
    let matches = match command(&registry).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(e) => {
            let e = shown_arguments(&registry, &given, e);
            let _ = e.print();
            return Ok(if e.use_stderr() { ExitCode::from(2) } else { ExitCode::SUCCESS });
        }
    };
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    // Before the configuration: it reads no file and needs no GDS. A reader that closes early is no failure.
    if name == "skill" {
        let _ = std::io::Write::write_all(&mut std::io::stdout(), SKILL.as_bytes());
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(subcommand) = registry.subcommands.iter().find(|s| s.command().get_name() == name) {
        if let Some(option) = not_honoured(&registry, &matches, subcommand.honours()) {
            groundkit_core::err!(
                "fprime-gk: error: --{option} is an option of `fprime-gk run`; `fprime-gk {name}` cannot honour it"
            );
            return Ok(ExitCode::from(2));
        }
    }
    let mut config = config(&matches, &registry)?;
    let replay = if name == "run" { sub.get_one::<String>("replay") } else { None };
    if let Some(database) = replay {
        config.database = Some(database.into());
        config.read_only = true;
    }
    groundkit_core::options::check_address("--bind", &config.bind)?;
    // Against the tabs of every plugin: the tab of a disabled plugin may stay in the file.
    if let Some(tab) = config.tab_order.keys().find(|tab| !registry.tabs.iter().any(|t| t.tab_id == tab.as_str())) {
        let tabs: Vec<_> = registry.tabs.iter().map(|t| t.tab_id).collect();
        return Err(Error::Config(format!("[tab_order]: no tab is called {tab:?}; the tabs are {}", tabs.join(", "))));
    }
    let registry = match config.disabled_plugins.is_empty() {
        true => registry,
        false => builder.registry(&config.disabled_plugins)?,
    };
    config.check_plugins(&registry)?;
    match name {
        "run" => {
            let app = deployment(&matches, sub, &mut config)?;
            serve(registry, config, app, sub.get_flag("open"))
        }
        "check" => {
            let app = deployment(&matches, sub, &mut config)?;
            check(&registry, &config, app.as_deref())
        }
        _ => {
            let subcommand = registry.subcommands.iter().find(|s| s.command().get_name() == name);
            let dictionary = || Ok(Arc::new(load_dictionary(&config)?));
            let client = || Ok(ApiClient { base_url: format!("http://{}{}", config.bind, groundkit_core::API_PATH) });
            let storage = || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(Error::Io)?;
                runtime.block_on(groundkit_core::open_read_only(&registry, &config))
            };
            let env = CliEnv {
                config: &config,
                registry: &registry,
                dictionary: &dictionary,
                client: &client,
                storage: &storage,
            };
            // The command line is built before the file is read: it still has the subcommands of a disabled plugin.
            let Some(subcommand) = subcommand else {
                let plugin = builder.subcommand_owner(name).unwrap_or_default();
                return Err(Error::Config(format!(
                    "`fprime-gk {name}` is a subcommand of plugin \"{plugin}\", which is in disabled_plugins"
                )));
            };
            subcommand.run(sub, &env)
        }
    }
}

/// What `--deployment`, `--app` and `--no-app` of `run` and `check` name: the dictionary goes to the
/// configuration unless one is given, the application to start is returned.
fn deployment(matches: &ArgMatches, sub: &ArgMatches, config: &mut Config) -> Result<Option<PathBuf>> {
    let mut app = sub.get_one::<String>("app").map(PathBuf::from);
    let named = sub.get_one::<String>("deployment");
    let deployment = match named {
        Some(directory) => Some(Deployment::find(Path::new(directory))?),
        // Nothing names a dictionary: the deployment of the project `fprime-gk` is started in.
        None if config.dictionary == Path::new("") && !config.read_only => {
            let deployment = Deployment::detect(&std::env::current_dir().map_err(Error::Io)?)?;
            groundkit_core::err!("deployment: {} (found from this directory)", deployment.dictionary()?.display());
            Some(deployment)
        }
        None => None,
    };
    let mut found = None;
    if let Some(deployment) = deployment {
        found = Some(deployment.root().to_path_buf());
        if config.dictionary == Path::new("") {
            config.dictionary = deployment.dictionary()?;
        }
        if app.is_none() && !sub.get_flag("no-app") {
            app = Some(deployment.app()?);
        }
    }
    // Also when the file sets `read_only`, which no conflict of the command line sees.
    if config.read_only && app.is_some() {
        let (option, instead) = match sub.get_one::<String>("app") {
            Some(_) => ("--app", "leave it out"),
            None => ("--deployment", "add --no-app to use its dictionary alone"),
        };
        return Err(Error::Config(format!(
            "{option} starts a flight application, which a read-only GDS has no link for: {instead}"
        )));
    }
    gds_yml_notice(matches, sub, config, found.as_deref());
    Ok(app)
}

/// Say that the `fprime-gds.yml` of the project is not read, and what does the same (CLI-8).
fn gds_yml_notice(matches: &ArgMatches, sub: &ArgMatches, config: &Config, deployment: Option<&Path>) {
    use clap::parser::ValueSource;
    if matches!(sub.try_get_one::<String>("replay"), Ok(Some(_))) {
        return;
    }
    let Some(file) = std::env::current_dir().ok().and_then(|here| crate::gds_yml::find(&here, deployment)) else {
        return;
    };
    let default = Config::default();
    let typed = |name: &str| {
        [matches, sub].iter().any(|m| {
            matches!(m.try_contains_id(name), Ok(true)) && m.value_source(name) == Some(ValueSource::CommandLine)
        })
    };
    // On the command line or in the configuration file.
    let given = |name: &str| match name {
        _ if typed(name) => true,
        "comm" => config.comm != default.comm,
        "framing" => config.framing != default.framing || !config.framing_layers.is_empty(),
        "no-app" => typed("app") || !typed("deployment"),
        _ => config.plugins.iter().any(|(plugin, options)| {
            name.strip_prefix(plugin.as_str())
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|o| options.get(o).is_some())
        }),
    };
    if let Some(notice) = crate::gds_yml::notice(&file, &given) {
        groundkit_core::err!("{notice}");
    }
}

/// The directory the flight application runs in: the one `fprime-gk` is started from.
fn app_directory() -> String {
    std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_else(|e| format!("unknown ({e})"))
}

/// The names of the options of the core and of the plugins, `config` apart: what configures `fprime-gk run`.
fn run_options(registry: &Registry) -> Vec<String> {
    let mut names: Vec<String> =
        ["read-only", "no-page"].iter().chain(OPTIONS.iter().map(|(name, _)| name)).map(|n| n.to_string()).collect();
    for manifest in &registry.manifests {
        names.extend(manifest.options.iter().map(|spec| option_name(manifest.name, spec.name)));
    }
    names
}

/// The first option of `fprime-gk run` given on the command line that the subcommand does not honour.
fn not_honoured(registry: &Registry, matches: &ArgMatches, honoured: &[&str]) -> Option<String> {
    use clap::parser::ValueSource;
    let mut levels = vec![matches];
    while let Some((_, sub)) = levels.last().and_then(|m| m.subcommand()) {
        levels.push(sub);
    }
    run_options(registry).into_iter().filter(|name| !honoured.contains(&name.as_str())).find(|name| {
        levels.iter().any(|m| {
            matches!(m.try_contains_id(name), Ok(true)) && m.value_source(name) == Some(ValueSource::CommandLine)
        })
    })
}

fn command(registry: &Registry) -> Command {
    let global = |name: &str, help: String| Arg::new(name.to_string()).long(name.to_string()).help(help).global(true);
    let defaults = groundkit_core::Config::default();
    let mut command = Command::new("fprime-gk")
        .about("F Prime GroundKit: command, monitor and test F Prime flight software")
        .version(groundkit_core::VERSION)
        .subcommand_required(true)
        .arg_required_else_help(true)
        // Of an option given twice the last value counts.
        .args_override_self(true)
        .arg(global(
            "config",
            "Configuration file [default: fprime-gk.toml when present]; given twice, the last one is read".into(),
        ))
        .arg(
            global("read-only", "Open the database without writing to it; the link is not started".into())
                .action(ArgAction::SetTrue),
        )
        .arg(global("no-page", "Serve the API alone, without the page".into()).action(ArgAction::SetTrue))
        // `-d` where --dictionary is honoured: a subcommand that does not honour it may have its own `-d`.
        .args(OPTIONS.iter().map(|(name, help)| match *name {
            "dictionary" => global(name, help.to_string()).short('d'),
            "comm" => global(name, with_values(help, registry.adapters.keys(), &defaults.comm)),
            "framing" => global(name, with_values(help, registry.framing_profiles.keys(), &defaults.framing)),
            "storage" => global(name, with_values(help, registry.storages.keys(), &defaults.storage)),
            _ => global(name, help.to_string()),
        }))
        .subcommand(
            Command::new("run")
                .about("Start the GDS")
                .arg(
                    Arg::new("replay")
                        .long("replay")
                        .value_name("DATABASE")
                        .conflicts_with_all(["deployment", "app"])
                        .help(
                            "Serve the runs of a database file without a link and without writing to it; \
                             the dictionary is the one stored with its last run",
                        ),
                )
                .args(deployment_args())
                .arg(Arg::new("open").long("open").action(ArgAction::SetTrue).help("Open the page in the browser")),
        )
        .subcommand(
            Command::new("check")
                .about("Load configuration, dictionary and plugins; print what would start")
                .after_help("check does not listen: an address of --bind that is in use passes, and run refuses it.")
                .args(deployment_args()),
        );
    for manifest in &registry.manifests {
        for spec in &manifest.options {
            let help = match spec.default {
                Some(default) => format!("{} [default: {default}]", spec.help),
                None => spec.help.to_string(),
            };
            command = command.arg(global(&option_name(manifest.name, spec.name), help));
        }
    }
    let run_options = run_options(registry);
    // It reads no configuration: its help shows none of the options of `fprime-gk run`.
    let unused: Vec<String> = run_options.iter().cloned().chain(["config".to_string()]).collect();
    let skill = Command::new("skill")
        .about("Print the agent skill (a SKILL.md file): how an AI agent operates a GDS with fprime-gk")
        .after_help(
            "Nothing is installed: redirect the output to where the agent reads its skills, for instance\n  \
             mkdir -p ~/.agents/skills/fprime-groundkit\n  \
             fprime-gk skill > ~/.agents/skills/fprime-groundkit/SKILL.md\n\
             Some agents read another directory, such as ~/.claude/skills. Print it again after an update \
             of fprime-gk:\nthe text is the one of this version.",
        );
    command = command.subcommand(without(skill, &unused.iter().collect::<Vec<_>>()));
    for subcommand in &registry.subcommands {
        let refused: Vec<&String> =
            run_options.iter().filter(|n| !subcommand.honours().contains(&n.as_str())).collect();
        command = command.subcommand(without(subcommand.command(), &refused));
    }
    command
}

/// The help of an option that takes a name the plugins registered, with those names and the default.
fn with_values<'a>(help: &str, values: impl Iterator<Item = &'a String>, default: &str) -> String {
    let values: Vec<&str> = values.map(String::as_str).collect();
    let (what, rest) = help.split_once(';').map_or((help, String::new()), |(what, rest)| (what, format!(";{rest}")));
    format!("{what}: {} [default: {default}]{rest}", values.join(", "))
}

/// The options of `run` that name the flight software, which `check` takes too.
fn deployment_args() -> [Arg; 3] {
    [
        Arg::new("deployment").long("deployment").value_name("DIRECTORY").help(
            "Build artefact directory of a deployment (or the directory holding build-artifacts): \
             its dictionary is used and its application is started, unless --dictionary or --app name others. \
             Without it and without a dictionary, the deployment found under build-artifacts from the current directory",
        ),
        Arg::new("app").long("app").value_name("PATH").help(
            "Flight application to start once the link listens, and to stop with the GDS, with what it started; \
             it runs in the directory fprime-gk is started from, in a process group of its own, and its output \
             goes to app.log in the log directory of the run; not with --read-only. A name without a `/` is \
             looked for in PATH, not in that directory",
        ),
        Arg::new("no-app")
            .long("no-app")
            .action(ArgAction::SetTrue)
            .conflicts_with("app")
            .help("Use the dictionary of the deployment only"),
    ]
}

/// The subcommand with the options of `fprime-gk run` it does not honour left out of its help, at every level.
/// They are still read, to be refused by name (`not_honoured`).
fn without(command: Command, refused: &[&String]) -> Command {
    let own: Vec<String> = command.get_arguments().map(|a| a.get_id().to_string()).collect();
    let flags = ["read-only", "no-page"];
    let hidden = refused.iter().filter(|name| !own.contains(name)).map(|name| {
        let arg = Arg::new(name.to_string()).long(name.to_string()).hide(true);
        if flags.contains(&name.as_str()) {
            arg.action(ArgAction::SetTrue)
        } else {
            arg
        }
    });
    let command = command.args(hidden.collect::<Vec<_>>());
    let nested: Vec<String> = command.get_subcommands().map(|c| c.get_name().to_string()).collect();
    nested.iter().fold(command, |command, name| command.mut_subcommand(name, |c| without(c, refused)))
}

/// The configuration file, then the command-line options over it.
fn config(matches: &ArgMatches, registry: &Registry) -> Result<Config> {
    let path = match matches.get_one::<String>("config") {
        Some(path) => Some(PathBuf::from(path)),
        None => Some(PathBuf::from(DEFAULT_CONFIG)).filter(|p| p.exists()),
    };
    let mut config = match &path {
        Some(path) => {
            groundkit_core::err!("configuration: {}", path.display());
            Config::load(path, registry)?
        }
        None => Config::default(),
    };
    let given = |name: &str| matches.get_one::<String>(name).cloned();
    if let Some(dictionary) = given("dictionary") {
        config.dictionary = dictionary.into();
    }
    if let Some(database) = given("database") {
        config.database = Some(database.into());
    }
    if let Some(logs) = given("logs") {
        config.logs = Some(logs.into());
    }
    if matches.get_flag("read-only") {
        config.read_only = true;
    }
    if matches.get_flag("no-page") {
        config.no_page = true;
    }
    for (name, target) in [
        ("comm", &mut config.comm),
        ("framing", &mut config.framing),
        ("storage", &mut config.storage),
        ("bind", &mut config.bind),
    ] {
        if let Some(value) = given(name) {
            *target = value;
        }
    }
    // A profile of the command line wins over the layers of the file, which would otherwise be used instead of it.
    if given("framing").is_some() {
        config.framing_layers.clear();
    }
    if let Some(names) = given("allow-host") {
        config.allowed_hosts = names.split(',').map(|name| name.trim().to_string()).collect();
    }
    for manifest in &registry.manifests {
        for spec in &manifest.options {
            if let Some(value) = given(&option_name(manifest.name, spec.name)) {
                config.plugins.entry(manifest.name.to_string()).or_default().set(spec.name, &value);
            }
        }
    }
    Ok(config)
}

fn load_dictionary(config: &Config) -> Result<Dictionary> {
    if config.dictionary == Path::new("") {
        return Err(Error::Config("no dictionary: give --dictionary or set `dictionary` in the configuration".into()));
    }
    Dictionary::load(&config.dictionary).map_err(|e| Error::Config(e.to_string()))
}

/// The size of the packet type field at the start of every packet, and where it comes from: flight
/// software built with another size gives packets no decoder takes, with nothing else to show why.
fn packet_type_size(dictionary: &Dictionary) -> String {
    const NAME: &str = "FwPacketDescriptorType";
    let defined = dictionary.json["typeDefinitions"]
        .as_array()
        .is_some_and(|types| types.iter().any(|ty| ty["qualifiedName"].as_str() == Some(NAME)));
    let bytes = match dictionary.config_type(NAME, groundkit_core::dictionary::Type::U16) {
        groundkit_core::dictionary::Type::Int { bits, .. } => bits / 8,
        _ => 2,
    };
    match (defined, bytes) {
        (true, _) => format!("{bytes} bytes ({NAME} of the dictionary)"),
        (false, 4) => format!("{bytes} bytes (a dictionary of F Prime v3 that does not define {NAME})"),
        (false, _) => format!("{bytes} bytes (the dictionary does not define {NAME})"),
    }
}

/// `fprime-gk check`: everything `run` does before it opens storage, the server or the link.
fn check(registry: &Registry, config: &Config, app: Option<&Path>) -> Result<ExitCode> {
    let dictionary = load_dictionary(config)?;
    // What `run` does, by the function `run` calls, so a configuration `run` refuses does not pass here.
    let groundkit_core::Preflight { layer_names: layers, decoders, .. } =
        groundkit_core::preflight(registry, config, &dictionary)?;
    // The address is read as `run` reads it, and not listened on: its port may be held by a GDS that runs.
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(Error::Io)?;
    runtime.block_on(groundkit_shell::listen_addresses(&config.bind))?;
    // And what `run` is refused before it opens the link, asked without making or changing a file.
    groundkit_core::check_files(registry, config)?;
    if let Some(app) = app {
        crate::launch::check_app(app)?;
    }

    groundkit_core::out!("dictionary: {} (version {})", config.dictionary.display(), dictionary.version());
    let (commands, events, channels) = (dictionary.commands.len(), dictionary.events.len(), dictionary.channels.len());
    groundkit_core::out!("  {commands} commands, {events} events, {channels} channels");
    groundkit_core::out!("  packet type: {}", packet_type_size(&dictionary));
    match app {
        Some(app) => {
            groundkit_core::out!("application: {}", app.display());
            groundkit_core::out!("  runs in {}", app_directory());
        }
        None => groundkit_core::out!("application: none (--deployment or --app starts one)"),
    }
    groundkit_core::out!("adapter: {}", config.comm);
    groundkit_core::out!("framing: {}", layers.join(" > "));
    groundkit_core::out!("storage: {}", config.storage);
    groundkit_core::out!("server: http://{}{}", config.bind, if config.no_page { " (API only, no page)" } else { "" });
    groundkit_core::out!("plugins:");
    for manifest in &registry.manifests {
        groundkit_core::out!("  {} {}", manifest.name, manifest.version);
        for spec in &manifest.options {
            let value = match config.plugin_config(registry, manifest.name)?.get(spec.name) {
                Some(_) if spec.secret => "<set>".to_string(),
                Some(value) => value,
                None => "<unset>".to_string(),
            };
            groundkit_core::out!("    --{} = {value}", option_name(manifest.name, spec.name));
        }
    }
    let kinds: Vec<_> = registry.kinds.iter().map(|k| k.id.as_str()).collect();
    groundkit_core::out!("record kinds: {}", kinds.join(", "));
    groundkit_core::out!("decoders: {}", decoders.len());
    let routes: Vec<_> = registry.routes.iter().map(|(_, r)| format!("/api/v1/{}", r.prefix)).collect();
    groundkit_core::out!("plugin routes: {}", routes.join(", "));
    let tabs: Vec<_> = registry.tabs.iter().map(|t| t.tab_id).collect();
    groundkit_core::out!("tabs: {}", tabs.join(", "));
    let subcommands: Vec<_> = registry.subcommands.iter().map(|s| s.command().get_name().to_string()).collect();
    groundkit_core::out!("subcommands: {}", subcommands.join(", "));
    groundkit_core::out!("check passed: nothing was started");
    Ok(ExitCode::SUCCESS)
}

/// A panic is contained and must not wait for the reader of standard error either: it goes to the log, as the
/// standard library writes it.
fn log_panic(panic: &std::panic::PanicHookInfo<'_>) {
    let thread = std::thread::current();
    let backtrace = std::backtrace::Backtrace::capture();
    let backtrace = match backtrace.status() {
        std::backtrace::BacktraceStatus::Captured => format!("stack backtrace:\n{backtrace}"),
        _ => String::new(),
    };
    groundkit_core::log_line(format!("thread '{}' {panic}\n{backtrace}", thread.name().unwrap_or("<unnamed>")));
}

/// `fprime-gk run`: the start order of docs/architecture.md, then serve until interrupted.
fn serve(registry: Registry, config: Config, app: Option<PathBuf>, open: bool) -> Result<ExitCode> {
    groundkit_core::start_log(std::io::stderr()).map_err(Error::Io)?;
    std::panic::set_hook(Box::new(log_panic));
    // No colours: the lines hold no escape sequence, of the program or of the data.
    tracing_subscriber::fmt().with_ansi(false).log_internal_errors(false).with_writer(|| VisibleLog).init();
    let runtime = tokio::runtime::Runtime::new().map_err(Error::Io)?;
    let running = Arc::new(Running::default());
    // Before anything is started, and before the watch of `exit_after_signal`: a signal that one sees is
    // seen here as well, whenever it comes, and ends `serve` as soon as the start is done.
    let stop = {
        let _runtime = runtime.enter();
        interrupted()
    };
    exit_after_signal(running.clone());
    let served = runtime.block_on(async {
        // An old database is shown with the dictionary it was recorded with (STO-5).
        let dictionary = match config.read_only && config.dictionary == Path::new("") {
            true => groundkit_core::stored_dictionary(&registry, &config).await?,
            false => load_dictionary(&config)?,
        };
        // Before the run directory and the storage exist: a refused address leaves nothing behind.
        let listener = groundkit_shell::bind(&config.bind).await?;
        let comm = config.comm.clone();
        // The application is started before storage is opened: one that cannot start leaves no run begun.
        // The link address is taken by then, so it connects, and is read once the link starts.
        let mut started = None;
        let launch = |arguments: Option<Vec<String>>, run_dir: Option<&Path>| {
            let Some(path) = app else { return Ok(()) };
            // The adapter says how the application reaches it; one that cannot leaves that to the application.
            let arguments = arguments.unwrap_or_else(|| {
                let comm = &comm;
                groundkit_core::err!("warning: --comm {comm} does not say how the application reaches it: the application is started without arguments");
                Vec::new()
            });
            groundkit_core::err!("application: {} runs in {}", path.display(), app_directory());
            let app = App::start(&path, &arguments, run_dir)?;
            running.set(&running.app, app.alive());
            started = Some(app);
            Ok(())
        };
        let core = match Core::start_after(registry, config, dictionary, launch).await {
            Ok(core) => Arc::new(core),
            Err(e) => {
                if let Some(app) = started {
                    app.stop().await;
                }
                return Err(e);
            }
        };
        let app = started;
        if let Some(app) = &app {
            app.tell(&core.status);
        }
        running.set(&running.core, core.clone());
        let what = if core.config.no_page { " (API only, no page)" } else { "" };
        let address = listener.local_addr().map_err(Error::Io)?;
        groundkit_core::err!("listening on http://{address}{what}");
        if let Some(warning) =
            groundkit_core::options::exposure_warning("--bind", address, "anyone who reaches it can command the spacecraft")
        {
            groundkit_core::err!("warning: {warning}");
            core.status.warn(&warning);
        }
        let url = format!("http://{}", listener.local_addr().map_err(Error::Io)?);
        if let Err(e) = core.start_link() {
            core.stop().await?;
            if let Some(app) = app {
                app.stop().await;
            }
            return Err(e);
        }
        if open {
            crate::launch::open_browser(&url);
        }
        let served = groundkit_shell::serve(core.clone(), listener, groundkit_shell::Limits::default(), stop).await;
        // The link first, so the records of the last packets are kept; then the application.
        let stopped = core.stop().await;
        if let Some(app) = app {
            app.stop().await;
        }
        stopped?;
        if served.is_ok() {
            let kept = core.run_dir.as_ref().map(|dir| format!(": the run is in {}", dir.display())).unwrap_or_default();
            groundkit_core::err!("stopped{kept}");
        }
        served.map(|()| ExitCode::SUCCESS)
    });
    // Not `drop`, which waits without limit for a thread that is inside plugin code that blocks.
    runtime.shutdown_background();
    served
}

/// How long after the signal the process ends, whatever still runs (LNK-14). The steps of an ordinary stop
/// have their own bounds (connections 2 s, plugin tasks 2 s, storage 3 s, application 2 s), 9 s if each took
/// all of its time: this limit is over them all, so a stop that slow is cut as well, with or without a plugin
/// at fault.
const EXIT_AFTER: Duration = Duration::from_secs(5);

/// What `exit_after_signal` needs of a GDS that does not stop.
#[derive(Default)]
struct Running {
    core: Mutex<Option<Arc<Core>>>,
    app: Mutex<Option<crate::launch::Alive>>,
}

impl Running {
    fn set<T>(&self, slot: &Mutex<Option<T>>, value: impl Into<Option<T>>) {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = value.into();
    }
}

/// End the process `EXIT_AFTER` after the signal when the ordinary stop has not: it kills the flight
/// application and says what was not written (LNK-14). On a thread and a runtime of its own, because
/// plugin code that blocks can keep the runtime of the GDS from seeing the signal at all.
fn exit_after_signal(running: Arc<Running>) {
    let watch = move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(async { interrupted().await });
        std::thread::sleep(EXIT_AFTER);
        let take = |slot: &Mutex<Option<_>>| slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        // Only while it has not been waited for: an application that ended is not this process any more.
        let killed = take(&running.app).is_some_and(|app| app.kill());
        let unwritten =
            running.core.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |c| c.records.unwritten());
        let application = if killed { "; the flight application was killed" } else { "" };
        tracing::error!(
            "the stop is not finished {} s after the signal: exiting; {unwritten} records accepted were not written{application}",
            EXIT_AFTER.as_secs()
        );
        groundkit_core::finish_log(Duration::from_millis(500));
        std::process::exit(1);
    };
    if let Err(e) = std::thread::Builder::new().name("exit-after-signal".into()).spawn(watch) {
        tracing::warn!(error = %e, "no thread to end the process when a stop takes too long");
    }
}

/// Completes on Ctrl-C or, on Unix, SIGTERM, SIGHUP (the terminal closed) or SIGQUIT.
/// A signal the GDS was started ignoring (`nohup`) stays ignored. The signals are listened for from
/// the call, inside a runtime, not from the first poll: one that comes in between is not lost.
fn interrupted() -> impl std::future::Future<Output = ()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        // Read once, before the first handler: a handler installed takes the signal out of that set.
        static IGNORED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        let ignored = *IGNORED.get_or_init(|| {
            let status = std::fs::read_to_string("/proc/self/status").ok()?;
            let mask = status.lines().find_map(|line| line.strip_prefix("SigIgn:"))?;
            u64::from_str_radix(mask.trim(), 16).ok()
        });
        let (told, mut any) = tokio::sync::mpsc::channel::<()>(1);
        for kind in [SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup(), SignalKind::quit()] {
            let ignored = ignored.is_some_and(|mask| mask & (1 << (kind.as_raw_value() - 1)) != 0);
            if let Some(mut signal) = (!ignored).then(|| signal(kind).ok()).flatten() {
                let told = told.clone();
                tokio::spawn(async move {
                    signal.recv().await;
                    let _ = told.send(()).await;
                });
            }
        }
        async move {
            // Without a sender `any` would complete at once.
            let _told = told;
            any.recv().await;
        }
    }
    #[cfg(not(unix))]
    groundkit_core::interrupt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::{Manifest, OptionSpec, Plugin};

    struct Named(&'static str, &'static str);

    impl Plugin for Named {
        fn manifest(&self) -> Manifest {
            let options = vec![OptionSpec { name: self.1, help: "", default: None, secret: false }];
            Manifest { name: self.0, version: "0", options, ..Manifest::default() }
        }
        fn register(&self, _: &mut Registry) -> Result<()> {
            Ok(())
        }
    }

    /// `--no-app` of a plugin "no" would be the `--no-app` of `run`: given twice, the command line panics (CUS-10).
    #[test]
    fn no_plugin_option_can_take_the_name_of_an_option_of_the_core_or_of_run_and_check() {
        let command = command(&Registry::new());
        let of = |c: &Command| c.get_arguments().map(|a| a.get_id().to_string()).collect::<Vec<_>>();
        let mut names = of(&command);
        for subcommand in ["run", "check"] {
            names.extend(of(command.find_subcommand(subcommand).unwrap()));
        }
        assert!(names.iter().any(|name| name == "no-app") && names.iter().any(|name| name == "read-only"));
        for name in names {
            for (at, _) in name.match_indices('-') {
                let (plugin, option): (&'static str, &'static str) =
                    (name[..at].to_string().leak(), name[at + 1..].to_string().leak());
                let refused = Registry::new().register(&Named(plugin, option)).map(|_| ()).unwrap_err().to_string();
                let said = format!(
                    "conflict: argument \"{name}\" is registered by both plugin \"core\" and plugin \"{plugin}\""
                );
                assert_eq!(refused, said);
            }
        }
    }
}
