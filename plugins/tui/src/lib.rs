//! What `fprime-gk tui` shows and takes, apart from its screen. Everything goes through the
//! public HTTP and WebSocket API: a command is checked, encoded and recorded by the GDS, as
//! with `fprime-gk command-send`.

mod complete;
mod filter;
mod line;
mod show;
mod tui;

use base64::Engine;
use complete::Names;
use filter::Filter;
use groundkit_client::{Client, ClientError, StreamMessage};
use groundkit_core::clap::ArgMatches;
use groundkit_core::kinds::{self, EventBody};
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{CliEnv, Dictionary, Error, Manifest, Plugin, Registry, Result};
use line::Line;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct TuiPlugin;

impl Plugin for TuiPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "tui",
            version: env!("CARGO_PKG_VERSION"),
            requires_kinds: vec![kinds::EVENT, kinds::COMMAND],
            requires_routes: vec!["commands"],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_subcommand(Arc::new(tui::Tui))
    }
}

const KINDS: &str = "fprime.event,fprime.channel,fprime.command";

/// How long the events that name the opcode of a command sent here are printed whatever the filters.
const RESULT: Duration = Duration::from_secs(10);

/// What the prompt and the stream share.
#[derive(Default)]
struct View {
    filter: Filter,
    /// Opcodes of the commands sent from this prompt, with the time of sending.
    sent: Vec<(u64, Instant)>,
}

impl View {
    /// Whether `record` is an event about a command this prompt has just sent.
    fn result_of_ours(&mut self, record: &Value) -> bool {
        self.sent.retain(|(_, at)| at.elapsed() < RESULT);
        let event: EventBody = kinds::read(&record["body"]);
        event.severity == "COMMAND"
            && event.args.as_object().is_some_and(|args| {
                args.values().any(|v| self.sent.iter().any(|(opcode, _)| v.as_u64() == Some(*opcode)))
            })
    }

    /// The line of `record`, as a terminal may be given it; `None` when the filters leave it out.
    fn line(&mut self, record: &Value, own: &str, colour: bool) -> Option<String> {
        let name = record["body"]["name"].as_str().unwrap_or("?");
        match record["kind"].as_str()? {
            kinds::EVENT => {
                (self.result_of_ours(record) || self.filter.allows(true, name)).then(|| show::event(record, colour))
            }
            kinds::CHANNEL => self.filter.allows(false, name).then(|| show::visible(&show::channel(record))),
            // The prompt prints the outcome of its own commands itself.
            kinds::COMMAND => (record["body"]["client"] != own).then(|| show::visible(&show::command(record))),
            _ => None,
        }
    }
}

type Shared = Arc<Mutex<View>>;

fn view(shared: &Shared) -> std::sync::MutexGuard<'_, View> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the stream gives: a record, a line about the connection, or the dictionary of the GDS
/// when it is another one than the last read.
enum Item<'a> {
    Record(&'a Value),
    Note(String),
    Dictionary(Box<Dictionary>),
}

/// The waits between two attempts to open the stream: the first, and the longest.
const WAITS: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));
/// A stream open for this long was a working one: the next wait is the first again.
const STEADY: Duration = Duration::from_secs(10);

/// The kinds of `KINDS` the GDS records, and those it does not (a GDS built without their plugin).
async fn kinds(api: &Client) -> (Vec<&'static str>, Vec<&'static str>) {
    let all = || KINDS.split(',');
    match api.get("/kinds", &[]).await {
        Ok(Value::Array(known)) => all().partition(|kind| known.iter().any(|k| k["id"] == *kind)),
        // No answer: the stream says what is wrong.
        _ => (all().collect(), Vec::new()),
    }
}

/// Live records of `kinds`, each once, in the order the GDS sends them. `*after` is the last
/// one seen (`None`: live only). `on` is given `None` once the stream is open, then each
/// record. Returns when the GDS drops this client for being slow; the caller connects again.
async fn follow(
    api: &Client,
    kinds: &str,
    after: &mut Option<u64>,
    on: &mut impl FnMut(Option<&Value>),
) -> Result<(), ClientError> {
    let mut stream = api.stream(kinds, *after).await?;
    on(None);
    loop {
        let at = match stream.next().await? {
            StreamMessage::Record(record) => {
                on(Some(&record));
                groundkit_client::seq(&record["seq"])
            }
            StreamMessage::Live(at) => at,
            StreamMessage::Lagged(last) => {
                *after = last.max(*after);
                return Ok(());
            }
        };
        *after = at.max(*after);
    }
}

/// Gives the stream to `on` until the process ends, connecting again when it stops. One note
/// when the stream is lost and one when it is open again; the attempts in between say nothing
/// and wait longer each time. `dictionary` is the dictionary as last read.
async fn stream(api: Client, mut dictionary: Value, mut on: impl FnMut(Item)) {
    let (mut after, mut wait, mut lost) = (None, WAITS.0, false);
    let mut without = Vec::new();
    loop {
        // A GDS started again may have another dictionary under the same version: the content is compared.
        if let Ok(read) = api.dictionary().await {
            if read.json != dictionary {
                dictionary.clone_from(&read.json);
                on(Item::Dictionary(Box::new(read)));
            }
        }
        let (kinds, missing) = kinds(&api).await;
        if missing != without {
            if !missing.is_empty() {
                on(Item::Note(format!("the GDS has no records of kind {}: none are shown", missing.join(", "))));
            }
            without = missing;
        }
        let mut opened = None;
        let ended = if kinds.is_empty() {
            Err(ClientError::Protocol("nothing to follow".into()))
        } else {
            let on = &mut |record: Option<&Value>| match record {
                Some(record) => on(Item::Record(record)),
                None => {
                    opened = Some(Instant::now());
                    if std::mem::take(&mut lost) {
                        on(Item::Note("the GDS answers again".to_string()));
                    }
                }
            };
            follow(&api, &kinds.join(","), &mut after, on).await
        };
        let Err(error) = ended else { continue };
        if !lost && !kinds.is_empty() {
            on(Item::Note(format!("{error}; trying again until the GDS answers")));
            lost = true;
        }
        // What the GDS recorded meanwhile is not printed: it may be another run.
        after = None;
        if opened.is_some_and(|at: Instant| at.elapsed() >= STEADY) {
            wait = WAITS.0;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(WAITS.1);
    }
}

/// The dictionary of the GDS as last read, with the names Tab completes.
struct Loaded {
    dictionary: Dictionary,
    names: Names,
}

type Current = Arc<Mutex<Arc<Loaded>>>;

fn loaded(current: &Current) -> Arc<Loaded> {
    current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

fn load(dictionary: Dictionary) -> Arc<Loaded> {
    Arc::new(Loaded { names: Names::of(&dictionary), dictionary })
}

/// Takes the dictionary the stream has read from a GDS that has another one; the line to print.
fn reload(current: &Current, read: Dictionary) -> String {
    *current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = load(read);
    "the GDS has another dictionary: names, completion and usage are from it now".to_string()
}

/// What the thread of the stream takes from a session.
struct Follower {
    shared: Shared,
    dictionary: Current,
}

/// On a signal that ends the process (SIGTERM, SIGHUP, SIGQUIT, SIGINT, SIGALRM, SIGUSR1, SIGUSR2), calls `restore` to put
/// the terminal back, then ends with 128 + the signal number. SIGKILL cannot be answered.
fn restore_on_signal(restore: impl FnOnce() + Send + 'static) {
    use tokio::signal::unix::{signal, SignalKind};
    let (ready, waits) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = groundkit_client::block_on(async {
            let (got, mut signals) = tokio::sync::mpsc::channel(1);
            let kinds = [
                SignalKind::terminate(),
                SignalKind::hangup(),
                SignalKind::quit(),
                SignalKind::interrupt(),
                SignalKind::alarm(),
                SignalKind::user_defined1(),
                SignalKind::user_defined2(),
            ];
            for kind in kinds {
                let (Ok(mut arrives), got) = (signal(kind), got.clone()) else { continue };
                tokio::spawn(async move {
                    arrives.recv().await;
                    let _ = got.send(kind.as_raw_value()).await;
                });
            }
            let _ = ready.send(());
            if let Some(number) = signals.recv().await {
                restore();
                std::process::exit(128 + number);
            }
        });
    });
    // The handlers are in place before the terminal is changed.
    let _ = waits.recv();
}

const PROMPT: &str = "fprime-gk> ";

struct Session {
    api: Client,
    dictionary: Current,
    shared: Shared,
    runtime: tokio::runtime::Runtime,
}

impl Session {
    /// Reads the dictionary of the GDS at `--url`; `name` is the subcommand, for the client name.
    fn open(name: &str, args: &ArgMatches, env: &CliEnv) -> Result<Session> {
        let api = Client::for_cli(args, env, &format!("fprime-gk-{name}-{}", std::process::id()))?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(Error::Io)?;
        let dictionary = runtime.block_on(async {
            api.check_version().await?;
            api.dictionary().await
        })?;
        let dictionary = Arc::new(Mutex::new(load(dictionary)));
        Ok(Session { api, dictionary, shared: Shared::default(), runtime })
    }

    /// For the thread of the stream: a client (a connection is not shared between two runtimes)
    /// and what the stream reads and changes.
    fn follower(&self) -> (Client, Follower) {
        let api = Client::new(self.api.base().to_string(), self.api.name().to_string());
        (api, Follower { shared: self.shared.clone(), dictionary: self.dictionary.clone() })
    }

    /// Does what `line` asks and returns what to print, as a terminal may be given it; `None` to leave.
    fn handle(&self, line: &str) -> Option<Vec<String>> {
        let answer = self.answer(line)?;
        // `HELP` is text of this program that says how a `\` is typed: `visible` would double each.
        let as_written = matches!(line::parse(line), Ok(Line::Help(None)));
        Some(if as_written { answer } else { answer.iter().map(|line| show::visible(line)).collect() })
    }

    fn answer(&self, line: &str) -> Option<Vec<String>> {
        let dictionary = &loaded(&self.dictionary).dictionary;
        let parsed = match line::parse(line) {
            Ok(parsed) => parsed,
            Err(error) => return Some(vec![error]),
        };
        let changed = |changed: bool, done: String| vec![if changed { done } else { "nothing to change".to_string() }];
        Some(match parsed {
            Line::Empty => Vec::new(),
            Line::Quit => return None,
            Line::Help(None) => show::HELP.lines().map(str::to_string).collect(),
            Line::Help(Some(name)) => show::help(dictionary, &name),
            Line::Dict(which, pattern) => {
                let mut lines = show::definitions(dictionary, which, pattern.as_deref());
                if lines.is_empty() {
                    lines.push("none".to_string());
                }
                lines
            }
            Line::Mute(on, target) => changed(
                view(&self.shared).filter.mute(on, &target),
                format!("{}: {target}", if on { "muted" } else { "unmuted" }),
            ),
            Line::Subscribe(on, pattern) => changed(
                view(&self.shared).filter.subscribe(on, &pattern),
                format!("{}: {pattern}", if on { "subscribed" } else { "unsubscribed" }),
            ),
            Line::Filters => view(&self.shared).filter.lines(),
            Line::ClearFilters => {
                view(&self.shared).filter = Filter::default();
                vec!["every event and channel sample is printed".to_string()]
            }
            Line::Cmd { name, args } => self.command(&name, &args),
            Line::RawUplink(bytes) => {
                let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                match self.runtime.block_on(self.api.post("/raw", &[], &json!({"data": data}))) {
                    Ok(_) => vec![format!("sent {} bytes as one packet: {}", bytes.len(), groundkit_core::hex(&bytes))],
                    Err(error) => vec![unsent(&error)],
                }
            }
        })
    }

    /// Sends a command through the GDS, which checks and encodes it; prints its record. A name
    /// the dictionary read here does not have is sent as well: the GDS is the judge.
    fn command(&self, name: &str, args: &[String]) -> Vec<String> {
        let dictionary = &loaded(&self.dictionary).dictionary;
        let known = show::command_parameters(dictionary, name);
        let refused = |message: &str| {
            let mut lines = vec![format!("not sent: {message}")];
            lines.extend(known.as_ref().map(|_| show::usage(dictionary, name)));
            lines
        };
        let request = match line::arguments(args, known.as_deref().unwrap_or(&[])) {
            Ok(args) => json!({"name": name, "args": args}),
            Err(twice) => return refused(&twice),
        };
        self.runtime.block_on(async {
            let sent = match self.api.post("/commands", &[], &request).await {
                Ok(sent) => sent,
                Err(ClientError::Status { status, message, .. }) if status.is_client_error() => {
                    return refused(&message);
                }
                Err(error) => return vec![unsent(&error)],
            };
            let Some(seq) = groundkit_client::seq(&sent["seq"]) else { return vec!["sent".to_string()] };
            // The record itself: the first after the one before it, or the first of all.
            let after = seq.checked_sub(1).map(|before| before.to_string());
            let mut query = vec![("kind", kinds::COMMAND), ("limit", "1")];
            query.extend(after.as_deref().map(|after| ("after_seq", after)));
            // The GDS answers before it has stored the record: wait for it, for a second at most.
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                let record = match self.api.get("/records", &query).await {
                    Ok(mut page) => page["records"].get_mut(0).map(Value::take).unwrap_or_default(),
                    Err(error) => return vec![format!("sent; its record could not be read: {error}")],
                };
                if !record.is_null() {
                    if let Some(opcode) = record["body"]["opcode"].as_u64() {
                        view(&self.shared).sent.push((opcode, Instant::now()));
                    }
                    return vec![show::command(&record)];
                }
                if Instant::now() >= deadline {
                    return vec!["sent; its record is not stored yet".to_string()];
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
    }
}

/// The line for a request that failed: one that found no GDS is known not to be sent, an error
/// answer of the GDS (`link down`) is its refusal, and of the others nothing is known.
fn unsent(error: &ClientError) -> String {
    match error {
        ClientError::NoServer(_) => format!("not sent: {error}"),
        ClientError::Status { status, message, .. } if status.is_client_error() => format!("not sent: {message}"),
        ClientError::Status { status, message, .. } => format!("refused: {status}: {message}"),
        ClientError::Protocol(_) => format!("no answer, it may have been sent: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, severity: &str, args: Value) -> Value {
        json!({"kind": "fprime.event", "flight_time": {"base": 2, "seconds": 1},
            "body": {"name": name, "severity": severity, "args": args, "display_text": "text"}})
    }

    #[test]
    fn only_a_request_that_found_no_gds_is_called_not_sent() {
        let answer =
            |status, message: &str| ClientError::Status { status, code: "code".into(), message: message.into() };
        assert!(unsent(&ClientError::NoServer("no GDS answers".into())).starts_with("not sent: "));
        let wrong = answer(groundkit_client::StatusCode::UNPROCESSABLE_ENTITY, "unknown command X");
        assert_eq!(unsent(&wrong), "not sent: unknown command X");
        let late = unsent(&ClientError::Protocol("the GDS did not answer: timed out".into()));
        assert!(late.starts_with("no answer, it may have been sent: "), "{late}");
        assert_eq!(
            unsent(&answer(groundkit_client::StatusCode::SERVICE_UNAVAILABLE, "link down")),
            "refused: 503 Service Unavailable: link down"
        );
    }

    #[test]
    fn the_stream_is_filtered() {
        let mut view = View::default();
        let channel = json!({"kind": "fprime.channel", "body": {"name": "A.b.Count", "display_text": "1"}});
        assert!(view.line(&channel, "me", false).is_some());
        assert!(view.line(&event("A.b.Done", "ACTIVITY_HI", json!({})), "me", false).is_some());
        view.filter.mute(true, "channels");
        view.filter.mute(true, "A.b.D*");
        assert!(view.line(&channel, "me", false).is_none());
        assert!(view.line(&event("A.b.Done", "ACTIVITY_HI", json!({})), "me", false).is_none());
        assert!(view.line(&json!({"kind": "gk.status", "body": {}}), "me", false).is_none());
    }

    #[test]
    fn the_events_of_a_command_sent_here_pass_the_filters() {
        let mut view = View::default();
        view.filter.mute(true, "events");
        let completed = event("A.disp.OpCodeCompleted", "COMMAND", json!({"Opcode": 16}));
        assert!(view.line(&completed, "me", false).is_none());
        view.sent.push((16, Instant::now()));
        assert!(view.line(&completed, "me", false).is_some());
        assert!(view.line(&event("A.disp.OpCodeCompleted", "COMMAND", json!({"Opcode": 17})), "me", false).is_none());
        assert!(view.line(&event("A.b.Done", "ACTIVITY_HI", json!({"count": 16})), "me", false).is_none());
        view.sent[0].1 = Instant::now().checked_sub(RESULT * 2).unwrap();
        assert!(view.line(&completed, "me", false).is_none());
    }

    #[test]
    fn commands_of_other_clients_are_printed() {
        let mut view = View::default();
        let record = |client: &str| {
            json!({"kind": "fprime.command", "ground_time": "T", "raw": "",
            "body": {"name": "A.b.NO_OP", "opcode": 1, "args": {}, "client": client, "outcome": "sent"}})
        };
        assert!(view.line(&record("gui"), "me", false).is_some());
        assert!(view.line(&record("me"), "me", false).is_none());
    }
}
