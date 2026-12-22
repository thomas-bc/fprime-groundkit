//! `fprime-gk files`: the file routes of a running GDS from the command line.

use crate::TransferState;
use groundkit_client::{block_on, url_arg, Client, ClientError};
use groundkit_core::clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::kinds::{self, EventBody};
use groundkit_core::serde_json::Value;
use groundkit_core::{CliEnv, Error, Result, Subcommand};
use std::process::ExitCode;
use std::time::Duration;

pub(crate) struct Files;

impl Subcommand for Files {
    fn command(&self) -> Command {
        Command::new("files")
            .about("File uplink and downlink of a running GDS")
            .subcommand_required(true)
            .arg(url_arg().global(true))
            .subcommand(
                Command::new("upload")
                    .about("Uplink a file and wait for the flight software to confirm it")
                    .arg(Arg::new("file").required(true).help("File on this machine"))
                    .arg(
                        Arg::new("destination")
                            .short('d')
                            .long("destination")
                            .required(true)
                            .help("Path on the spacecraft"),
                    )
                    .args(wait_args()),
            )
            .subcommand(Command::new("queue").about("Show the uplink queue"))
            .subcommand(Command::new("pause").about("Pause the uplink queue; the file being sent is canceled"))
            .subcommand(Command::new("resume").about("Resume the uplink queue"))
            .subcommand(
                Command::new("cancel")
                    .about("Cancel the file being sent or remove a queued file")
                    .arg(Arg::new("id").required(true).help("Identifier shown by `queue`")),
            )
            .subcommand(
                Command::new("list")
                    .about("List the downlinks of this run and the downlinked files")
                    .arg(Arg::new("wait").long("wait").value_name("NAME").help(
                        "Wait until the latest downlink of this name (or destination) has ended, and print its \
                         line only: exit 0 when the file is whole on the ground, 1 when it failed or at --timeout. \
                         A downlink that started before the last command that names the file is not waited for",
                    ))
                    .arg(
                        Arg::new("timeout")
                            .short('t')
                            .long("timeout")
                            .value_name("SECONDS")
                            .value_parser(groundkit_core::clap::value_parser!(f64))
                            .default_value("60")
                            .requires("wait")
                            .help("Maximum time --wait waits"),
                    ),
            )
            .subcommand(
                Command::new("download")
                    .about("Copy a downlinked file to this machine")
                    .arg(Arg::new("name").required(true).help("Name shown by `list`"))
                    .arg(Arg::new("output").short('o').long("output").help("Where to write it (default: the name)")),
            )
    }

    fn honours(&self) -> &'static [&'static str] {
        &["bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        block_on(run(args, &Client::for_cli(args, env, "fprime-gk-cli")?))?
    }
}

/// The waiting options of `fprime-gk file-uplink`.
fn wait_args() -> [Arg; 2] {
    [
        Arg::new("timeout")
            .short('t')
            .long("timeout")
            .value_name("SECONDS")
            .value_parser(groundkit_core::clap::value_parser!(f64))
            .help(
                "Maximum time to wait for the uplink to complete [default: as long as it progresses; \
                 60 seconds without progress end the wait]",
            ),
        Arg::new("no-wait")
            .long("no-wait")
            .action(ArgAction::SetTrue)
            .help("Queue the file for uplink and return at once"),
    ]
}

/// `fprime-gk file-uplink`: `files upload` with the destination as second argument.
pub(crate) struct FileUplink;

impl Subcommand for FileUplink {
    fn command(&self) -> Command {
        Command::new("file-uplink")
            .about("Uplink a file through a running GDS and wait for the flight software to confirm it")
            .arg(url_arg())
            .arg(Arg::new("file").value_name("file-path").required(true).help("Path to the local file to uplink"))
            .arg(Arg::new("destination").required(true).help("Destination path on the spacecraft"))
            .args(wait_args())
            .arg(
                Arg::new("file-uplink-chunk-size")
                    .long("file-uplink-chunk-size")
                    .value_name("BYTES")
                    .value_parser(groundkit_core::clap::value_parser!(u16).range(1..))
                    .help("Bytes of file data per packet of this uplink [default: the one of the running GDS]"),
            )
            .arg(
                Arg::new("file-uplink-cooldown")
                    .long("file-uplink-cooldown")
                    .value_name("SECONDS")
                    .value_parser(groundkit_core::clap::value_parser!(f64))
                    .help(
                        "Seconds between two packets of this uplink, at most 60 [default: the one of the running GDS]",
                    ),
            )
    }

    fn honours(&self) -> &'static [&'static str] {
        &["bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        block_on(upload(args, &Client::for_cli(args, env, "fprime-gk-cli")?))?
    }
}

/// The message of an error answer of the GDS; any other failure ends the subcommand.
fn refusal(error: ClientError) -> Result<String> {
    match error {
        ClientError::Status { message, .. } => Ok(message),
        other => Err(other.into()),
    }
}

/// The event of the flight software that confirms an uplink: of `FileUplink`, or of `CfdpManager` when the
/// GDS runs with the option `protocol = cfdp`.
fn receipt(cfdp: bool) -> &'static str {
    if cfdp {
        "RxFileTransferCompleted"
    } else {
        "FileReceived"
    }
}

/// The line for an uplink that no receipt event confirmed.
fn unconfirmed(cfdp: bool, when: &str) -> String {
    format!("Error: no '{}' event received {when}; uplink unconfirmed", receipt(cfdp))
}

/// A file to queue, as `fprime-gk file-uplink` was asked.
#[derive(Debug, PartialEq)]
struct Request {
    /// Only the name goes to the GDS: the source path of the start packet is that name in its uplink directory.
    name: String,
    content: Vec<u8>,
    /// The query of `POST /files/uplink`.
    query: Vec<(&'static str, String)>,
    /// How long the uplink is waited for at most; without it, as long as it progresses.
    timeout: Option<Duration>,
    /// The pause between two packets that this uplink asks for.
    cooldown: Option<f64>,
}

/// How long the queue may show nothing new of an uplink before the wait for it ends, the pause between two of
/// its packets aside.
const STALL: Duration = Duration::from_secs(60);

/// The time without progress that ends the wait: `STALL` and the pause between two packets, the one this
/// uplink asked for or the one of the GDS, which `queue` gives.
fn stall(asked: Option<f64>, queue: &Value) -> Duration {
    let cooldown = asked.or_else(|| queue["cooldown"].as_f64()).unwrap_or(0.0);
    STALL + Duration::try_from_secs_f64(cooldown.min(crate::MAX_COOLDOWN)).unwrap_or_default()
}

/// What the queue last showed of an uplink that is waited for, and when that last changed.
struct Progress {
    /// The state of the uplink, its bytes sent, and the bytes sent of the files before it while it is queued.
    seen: Option<(String, u64, u64)>,
    since: tokio::time::Instant,
}

impl Progress {
    fn new(now: tokio::time::Instant) -> Progress {
        Progress { seen: None, since: now }
    }

    /// Reads the queue at `now` and gives the time since the uplink `id` last progressed: since its state or
    /// its bytes sent changed or, while it is queued, since a file before it had more bytes sent. A paused
    /// queue changes none of these.
    fn stalled(&mut self, queue: &Value, id: &str, now: tokio::time::Instant) -> Duration {
        let files = queue["files"].as_array().map(Vec::as_slice).unwrap_or_default();
        let at = files.iter().position(|file| file["id"] == id).unwrap_or(files.len());
        let state = files.get(at).and_then(|file| file["state"].as_str()).unwrap_or_default();
        let done = |file: &Value| file["done"].as_u64().unwrap_or(0);
        let ahead = if state == TransferState::Queued.as_str() { files[..at].iter().map(done).sum() } else { 0 };
        let seen = Some((state.to_string(), files.get(at).map_or(0, done), ahead));
        if self.seen != seen {
            (self.seen, self.since) = (seen, now);
        }
        now.saturating_duration_since(self.since)
    }
}

/// How a wait that the uplink did not end is said: `limit` is the `--timeout` that ended it, and without one
/// it ended after `stalled` without progress. `entry` is the uplink in `queue`.
fn still_queued(name: &str, limit: Option<Duration>, stalled: Duration, queue: &Value, entry: &Value) -> String {
    let ended = match limit {
        Some(limit) => format!("uplink of '{name}' did not complete within {:?} seconds", limit.as_secs_f64()),
        None => format!("no progress of the uplink of '{name}' for {} seconds", stalled.as_secs()),
    };
    let still = match entry["state"].as_str() == Some(TransferState::Transferring.as_str()) {
        true => format!("it is still being sent ({}%)", percent(entry)),
        false => "it is still queued".to_string(),
    };
    // A paused queue sends nothing: without this the wait ends with no reason.
    let paused = match queue["paused"] == true {
        true => ": the uplink queue is paused, `fprime-gk files resume` starts it",
        false => "",
    };
    format!("Error: {ended}; {still}{paused}")
}

/// The part of an uplink of the queue that is sent, in percent.
fn percent(entry: &Value) -> u64 {
    entry["done"].as_u64().unwrap_or(0) * 100 / entry["size"].as_u64().unwrap_or(0).max(1)
}

/// What the command line asks to queue, refused here as the GDS would refuse it; the inner error is the line to print.
fn request(args: &ArgMatches) -> Result<std::result::Result<Request, String>> {
    let file = std::path::Path::new(text(args, "file"));
    if !file.is_file() {
        return Ok(Err(format!("Error: File not found at {}", file.display())));
    }
    let content = std::fs::read(file).map_err(|e| Error::Invalid(format!("{}: {e}", file.display())))?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut query = vec![("name", name.clone()), ("destination", text(args, "destination").to_string())];
    if let Some(chunk) = args.try_get_one::<u16>("file-uplink-chunk-size").ok().flatten() {
        query.push(("chunk", chunk.to_string()));
    }
    let cooldown = args.try_get_one::<f64>("file-uplink-cooldown").ok().flatten().copied();
    if let Some(cooldown) = &cooldown {
        if let Err(Error::Config(wrong)) = crate::cooldown("--file-uplink-cooldown", *cooldown) {
            return Ok(Err(format!("Error starting file uplink: {wrong}")));
        }
        query.push(("cooldown", cooldown.to_string()));
    }
    let timeout = match args.try_get_one::<f64>("timeout").ok().flatten() {
        Some(seconds) => match groundkit_core::options::seconds("--timeout", *seconds) {
            Ok(timeout) => Some(timeout),
            Err(wrong) => return Ok(Err(format!("Error: {wrong}"))),
        },
        None => None,
    };
    Ok(Ok(Request { name, content, query, timeout, cooldown }))
}

/// `fprime-gk file-uplink`: queue the file and follow its entry in the queue until the GDS settles it:
/// `finished` when the flight software confirmed this file, otherwise the state and its reason.
async fn upload(args: &ArgMatches, api: &Client) -> Result<ExitCode> {
    let Request { name, content, query, timeout, cooldown } = match request(args)? {
        Ok(request) => request,
        Err(refused) => {
            groundkit_core::err!("{refused}");
            return Ok(ExitCode::FAILURE);
        }
    };
    // Read before the file is queued: the events of this uplink come after it.
    let cursor = api.get("/cursor", &[]).await?;
    let after = cursor["seq"].as_str().unwrap_or("0").to_string();
    let deadline = timeout.map(|timeout| (tokio::time::Instant::now() + timeout, timeout));

    let query: Vec<_> = query.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let json = match api.post_bytes("/files/uplink", &query, content).await {
        Ok(json) => json,
        Err(error @ ClientError::Protocol(_)) => {
            groundkit_core::err!("error: {}", error.of_request("the file was taken for uplink"));
            return Ok(ExitCode::FAILURE);
        }
        Err(error) => {
            groundkit_core::err!("Error starting file uplink: {}", refusal(error)?);
            return Ok(ExitCode::FAILURE);
        }
    };
    // The path that is sent.
    let shown = json["destination"].as_str().unwrap_or_default();
    groundkit_core::out!("Queued '{}' for uplink to '{shown}'", text(args, "file"));
    if let Some(notice) = json["notice"].as_str() {
        groundkit_core::out!("Note: {notice}");
    }
    if args.get_flag("no-wait") {
        return Ok(ExitCode::SUCCESS);
    }
    let cfdp = json["protocol"] == "cfdp";
    let id = json["id"].as_str().unwrap_or_default();
    match wait_sent(api, id, &name, cfdp, deadline, cooldown).await? {
        // With CFDP the GDS matched the event of the transaction of this file: `finished` says it all.
        Some(true) if cfdp => {
            groundkit_core::out!("Flight software confirmed receipt: '{}' for '{name}'", receipt(cfdp));
            Ok(ExitCode::SUCCESS)
        }
        Some(true) => confirmed(api, after, id, shown).await,
        Some(false) => Ok(ExitCode::FAILURE),
        None => Ok(ExitCode::FAILURE),
    }
}

/// Which lines of progress of an uplink are printed: each new percentage on a terminal, and at most one
/// line in `Printed::EVERY` otherwise, where every line is kept (a file, a log, the context of an agent).
struct Printed {
    terminal: bool,
    last: Option<(u64, std::time::Instant)>,
}

impl Printed {
    const EVERY: Duration = Duration::from_secs(1);

    fn new(terminal: bool) -> Self {
        Self { terminal, last: None }
    }

    /// Whether `percent`, read at `now`, is printed; it is then the last one printed.
    fn due(&mut self, percent: u64, now: std::time::Instant) -> bool {
        let due = match self.last {
            None => true,
            Some((last, at)) => last != percent && (self.terminal || now.duration_since(at) >= Self::EVERY),
        };
        if due {
            self.last = Some((percent, now));
        }
        due
    }
}

/// Follows the queue until every packet of the uplink `id` is sent (`true`) or it ended otherwise, which is
/// said (`false`). `None` when the wait ended first, which is said too: at `deadline`, the time of `--timeout`
/// with its length, or without one when the uplink did not progress for `stall` (`cooldown` is what it asked).
async fn wait_sent(
    api: &Client,
    id: &str,
    name: &str,
    cfdp: bool,
    deadline: Option<(tokio::time::Instant, Duration)>,
    cooldown: Option<f64>,
) -> Result<Option<bool>> {
    let mut printed = Printed::new(std::io::IsTerminal::is_terminal(&std::io::stdout()));
    let mut progress = Progress::new(tokio::time::Instant::now());
    loop {
        let queue = api.get("/files/uplink", &[]).await?;
        let Some(entry) = queue["files"].as_array().into_iter().flatten().find(|t| t["id"] == id) else {
            groundkit_core::err!("Error: '{name}' is no longer tracked by the uplinker");
            return Ok(Some(false));
        };
        let percent = percent(entry);
        // A state this command line does not know is waited out like one that has not ended.
        match entry["state"].as_str().unwrap_or_default().parse::<TransferState>().ok() {
            Some(TransferState::Transferring) if printed.due(percent, std::time::Instant::now()) => {
                groundkit_core::out!("Uplinking '{name}': {percent}%");
            }
            Some(TransferState::Finished) => {
                groundkit_core::out!(
                    "All uplink packets sent for '{name}' to '{}'",
                    entry["destination"].as_str().unwrap_or("-")
                );
                return Ok(Some(true));
            }
            // Every packet is sent and the flight software said nothing about the file.
            Some(TransferState::Sent) => {
                groundkit_core::err!("{}", unconfirmed(cfdp, &format!("for '{name}'")));
                return Ok(Some(false));
            }
            Some(state @ (TransferState::Failed | TransferState::Canceled | TransferState::Removed)) => {
                let state = state.as_str();
                match entry["reason"].as_str() {
                    Some(reason) => {
                        groundkit_core::err!("Uplink of '{name}' {state}: {}", groundkit_core::visible(reason))
                    }
                    None => groundkit_core::err!("Uplink of '{name}' {state}"),
                }
                return Ok(Some(false));
            }
            Some(TransferState::Queued | TransferState::Transferring) | None => {}
        }
        let now = tokio::time::Instant::now();
        let stalled = progress.stalled(&queue, id, now);
        let ended = match deadline {
            Some((deadline, _)) => now >= deadline,
            None => stalled >= stall(cooldown, &queue),
        };
        if ended {
            let limit = deadline.map(|(_, limit)| limit);
            groundkit_core::err!("{}", still_queued(name, limit, stalled, &queue, entry));
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The uplink is `finished`: the GDS saw the `FileReceived` of this file. Prints that event, found among
/// the events after `after` and from the start of the uplink `id` on by the destination it names; events
/// of other transfers say nothing of this one.
async fn confirmed(api: &Client, mut after: String, id: &str, destination: &str) -> Result<ExitCode> {
    // The queue starts a file once the one before is answered: the event of this file is the first that
    // names its destination from its start on, not the first since it was queued.
    let queue = api.get("/files/uplink", &[]).await?;
    let entry = queue["files"].as_array().into_iter().flatten().find(|t| t["id"] == id);
    let started = entry.and_then(|t| t["started"].as_str()).unwrap_or_default().to_string();
    loop {
        let mut query = vec![("kind", kinds::EVENT), ("after_seq", after.as_str())];
        if !started.is_empty() {
            query.push(("from", &started));
        }
        let page = api.get("/records", &query).await?;
        for record in page["records"].as_array().into_iter().flatten() {
            let event: EventBody = kinds::read(&record["body"]);
            let file = event.args["fileName"].as_str().unwrap_or_default();
            if event.name.ends_with(&format!(".{}", receipt(false))) && crate::uplink::names(file, destination) {
                let line = groundkit_core::visible(&groundkit_core::event_line(record)).into_owned();
                groundkit_core::out!("Flight software confirmed receipt: {line}");
                return Ok(ExitCode::SUCCESS);
            }
        }
        match page["next"].as_str() {
            Some(next) => after = next.to_string(),
            None => break,
        }
    }
    groundkit_core::out!("Flight software confirmed receipt of '{destination}'");
    Ok(ExitCode::SUCCESS)
}

/// Writes a downlinked file where `download` is told to.
fn save(args: &ArgMatches, body: &[u8]) -> Result<ExitCode> {
    // The output is a path of this machine chosen by the operator; the default is a base name.
    let default = crate::base_name(text(args, "name")).map_err(Error::Invalid)?;
    let output = args.get_one::<String>("output").map_or(default, String::as_str);
    std::fs::write(output, body).map_err(|e| Error::Invalid(format!("{output}: {e}")))?;
    groundkit_core::out!("{output}: {} bytes", body.len());
    Ok(ExitCode::SUCCESS)
}

fn text<'a>(args: &'a ArgMatches, name: &str) -> &'a str {
    args.get_one::<String>(name).map(String::as_str).unwrap_or_default()
}

/// Percent-encode a path segment or a query value.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"._-~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

async fn run(args: &ArgMatches, api: &Client) -> Result<ExitCode> {
    let (name, sub) = args.subcommand().expect("a subcommand is required");
    if name == "upload" {
        return upload(sub, api).await;
    }
    if let Some(waited) = (name == "list").then(|| sub.get_one::<String>("wait")).flatten() {
        return wait_downlink(api, waited, sub.get_one::<f64>("timeout").copied().unwrap_or(60.0)).await;
    }
    let none = Vec::new;
    let answer = match name {
        "queue" => api.get("/files/uplink", &[]).await,
        "pause" | "resume" => api.post_bytes(&format!("/files/uplink/{name}"), &[], none()).await,
        "cancel" => api.post_bytes(&format!("/files/uplink/{}/cancel", encode(text(sub, "id"))), &[], none()).await,
        "list" => api.get("/files/downlink", &[]).await,
        "download" => match api.get_bytes(&format!("/files/downlink/{}", encode(text(sub, "name")))).await {
            Ok(body) => return save(sub, &body),
            Err(error) => Err(error),
        },
        _ => unreachable!("clap accepts the subcommands above only"),
    };
    let json = match answer {
        Ok(json) => json,
        Err(error @ ClientError::Protocol(_)) if matches!(name, "pause" | "resume" | "cancel") => {
            groundkit_core::err!("error: {}", error.of_request(&format!("the {name} was done")));
            return Ok(ExitCode::FAILURE);
        }
        Err(error) => {
            groundkit_core::err!("error: {}", refusal(error)?);
            return Ok(ExitCode::FAILURE);
        }
    };
    let rows = |list: &Value| list.as_array().into_iter().flatten().for_each(row);
    match name {
        "list" => {
            rows(&json["transfers"]);
            for file in json["files"].as_array().into_iter().flatten() {
                groundkit_core::out!("{}  {} bytes", file["name"].as_str().unwrap_or("-"), file["size"]);
            }
        }
        _ => {
            let paused = if json["paused"] == true { "paused" } else { "running" };
            groundkit_core::out!(
                "queue: {paused}, link: {}, last received: {}",
                json["link"].as_str().unwrap_or("-"),
                json["last_received"].as_str().unwrap_or("never")
            );
            rows(&json["files"]);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The line of a transfer in `files queue` and `files list`.
fn row(t: &Value) {
    let reason = t["reason"].as_str().map(|r| format!(" ({r})")).unwrap_or_default();
    groundkit_core::out!(
        "{}  {}  {}/{} bytes  {} -> {}  {}{reason}",
        t["id"].as_str().unwrap_or("-"),
        t["state"].as_str().unwrap_or("-"),
        t["done"],
        t["size"],
        t["source"].as_str().unwrap_or("-"),
        t["destination"].as_str().unwrap_or("-"),
        t["name"].as_str().unwrap_or("-"),
    );
}

/// The latest downlink of `transfers` that `name` names, by the name of its file on the ground or by its
/// destination as the flight software gave it.
fn latest_downlink<'a>(transfers: &'a Value, name: &str) -> Option<&'a Value> {
    let named = |t: &&Value| t["name"] == name || t["destination"] == name;
    transfers.as_array().into_iter().flatten().rfind(named)
}

/// Whether a command names the file `name`: one of its arguments is that name or a path that ends with it.
fn names_file(args: &Value, name: &str) -> bool {
    match args {
        Value::String(text) => text == name || text.strip_suffix(name).is_some_and(|path| path.ends_with('/')),
        Value::Array(list) => list.iter().any(|value| names_file(value, name)),
        Value::Object(map) => map.values().any(|value| names_file(value, name)),
        _ => false,
    }
}

/// Whether the transfer started before `asked`, a ground time as the records and the transfers give it
/// (one format, so that the texts compare as the times).
fn before(transfer: &Value, asked: Option<&str>) -> bool {
    matches!((transfer["started"].as_str(), asked), (Some(started), Some(asked)) if started < asked)
}

/// The ground time of the last command of the run that names the file `name`, if one was sent.
async fn asked_at(api: &Client, name: &str) -> Result<Option<String>> {
    // A send is answered when its record has a number, which can be before the storage holds it: the last
    // number given is read first, and the commands are read once the storage has that record (or after two
    // seconds, for a record the storage did not keep).
    let last = api.get("/cursor", &[]).await?["seq"].as_str().and_then(|seq| seq.parse::<u64>().ok()).unwrap_or(0);
    let stored = tokio::time::Instant::now() + Duration::from_secs(2);
    while last > 0 && tokio::time::Instant::now() < stored {
        let query = [("after_seq", (last - 1).to_string()), ("limit", "1".to_string())];
        let query: Vec<_> = query.iter().map(|(name, value)| (*name, value.as_str())).collect();
        if api.get("/records", &query).await?["records"].as_array().is_some_and(|page| !page.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (mut after, mut asked) = ("0".to_string(), None);
    loop {
        let query = [("kind", "fprime.command"), ("after_seq", after.as_str())];
        let page = api.get("/records", &query).await?;
        for record in page["records"].as_array().into_iter().flatten() {
            if record["body"]["outcome"] == "sent" && names_file(&record["body"]["args"], name) {
                asked = record["ground_time"].as_str().map(str::to_string);
            }
        }
        match page["next"].as_str() {
            Some(next) => after = next.to_string(),
            None => return Ok(asked),
        }
    }
}

/// `files list --wait <name>`: follows the downlinks until the latest one of that name has ended, and prints
/// its line. Success when it is `finished`, the file whole on the ground; failure when it ended otherwise or
/// when `seconds` have passed, which is said.
async fn wait_downlink(api: &Client, name: &str, seconds: f64) -> Result<ExitCode> {
    let Ok(timeout) = Duration::try_from_secs_f64(seconds) else {
        groundkit_core::err!("error: --timeout {seconds}: not a time that can be waited");
        return Ok(ExitCode::FAILURE);
    };
    let Some(deadline) = tokio::time::Instant::now().checked_add(timeout) else {
        groundkit_core::err!("error: --timeout {seconds}: not a time that can be waited");
        return Ok(ExitCode::FAILURE);
    };
    // The downlink that was asked for last: one of this name that had ended before the last command that
    // names the file was sent is an earlier one, and is not what is waited for.
    let asked = asked_at(api, name).await?;
    loop {
        let json = match api.get("/files/downlink", &[]).await {
            Ok(json) => json,
            Err(error) => {
                groundkit_core::err!("error: {}", refusal(error)?);
                return Ok(ExitCode::FAILURE);
            }
        };
        let found = latest_downlink(&json["transfers"], name).filter(|t| !before(t, asked.as_deref()));
        let state = found.and_then(|t| t["state"].as_str()?.parse::<TransferState>().ok());
        match (found, state) {
            (Some(transfer), Some(TransferState::Finished)) => {
                row(transfer);
                return Ok(ExitCode::SUCCESS);
            }
            (Some(transfer), Some(state)) if !matches!(state, TransferState::Queued | TransferState::Transferring) => {
                row(transfer);
                return Ok(ExitCode::FAILURE);
            }
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            let seen = match found {
                Some(t) => {
                    format!("it is {} with {}/{} bytes", t["state"].as_str().unwrap_or("-"), t["done"], t["size"])
                }
                None => "no downlink of this name has started".to_string(),
            };
            groundkit_core::err!(
                "Error: the downlink of '{}' did not end within {seconds} seconds: {seen}",
                groundkit_core::visible(name)
            );
            return Ok(ExitCode::FAILURE);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(line: &[&str]) -> std::result::Result<Request, String> {
        request(&FileUplink.command().get_matches_from([&["file-uplink"], line].concat())).unwrap()
    }

    /// Output that is kept (a pipe, a file) gets one line of progress a second at most; a terminal each
    /// new percentage, as before.
    #[test]
    fn progress_is_printed_once_a_second_when_the_output_is_not_a_terminal() {
        let start = std::time::Instant::now();
        // The queue is read every 250 ms: 40 readings in 10 s, each with a new percentage.
        let printed = |terminal: bool| {
            let mut printed = Printed::new(terminal);
            let at = |reading: u32| start + Duration::from_millis(250) * reading;
            (0..40).filter(|&reading| printed.due(u64::from(reading), at(reading))).collect::<Vec<_>>()
        };
        assert_eq!(printed(false), [0, 4, 8, 12, 16, 20, 24, 28, 32, 36]);
        assert_eq!(printed(true), (0..40).collect::<Vec<_>>());
        // A percentage that did not change is not printed again, however long it lasts.
        let mut stalled = Printed::new(false);
        assert!(stalled.due(7, start) && !stalled.due(7, start + Duration::from_secs(5)));
    }

    #[test]
    fn a_wait_takes_the_latest_downlink_of_the_name_or_of_the_destination() {
        let transfers = groundkit_core::serde_json::json!([
            {"id": "down-1", "name": "a.bin", "destination": "/ground/a.bin", "state": "failed"},
            {"id": "down-2", "name": "b.bin", "destination": "b.bin", "state": "finished"},
            {"id": "down-3", "name": "a.bin", "destination": "/ground/a.bin", "state": "transferring"},
        ]);
        let id = |name: &str| latest_downlink(&transfers, name).map(|t| t["id"].as_str().unwrap().to_string());
        assert_eq!(id("a.bin").as_deref(), Some("down-3"));
        assert_eq!(id("/ground/a.bin").as_deref(), Some("down-3"));
        assert_eq!(id("b.bin").as_deref(), Some("down-2"));
        assert_eq!(id("bin"), None);
    }

    #[test]
    fn a_wait_leaves_the_downlink_that_started_before_the_command_that_names_the_file() {
        let args = groundkit_core::serde_json::json!(["source.bin", "/ground/a.bin"]);
        assert!(names_file(&args, "a.bin") && names_file(&args, "/ground/a.bin") && names_file(&args, "source.bin"));
        assert!(!names_file(&args, "bin") && !names_file(&args, "ba.bin") && !names_file(&args, "ground"));
        let transfer = groundkit_core::serde_json::json!({"started": "2026-01-01T00:00:01.000000Z"});
        assert!(before(&transfer, Some("2026-01-01T00:00:01.000001Z")));
        assert!(!before(&transfer, Some("2026-01-01T00:00:00.999999Z")) && !before(&transfer, None));
    }

    #[test]
    fn what_is_queued_is_checked_before_the_gds_is_asked() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let queued = asked(&[file, "/seq/a.bin", "--file-uplink-chunk-size", "64", "--file-uplink-cooldown", "0.5"]);
        let queued = queued.unwrap();
        assert_eq!((queued.name.as_str(), queued.content), ("Cargo.toml", std::fs::read(file).unwrap()));
        let query = [("name", "Cargo.toml"), ("destination", "/seq/a.bin"), ("chunk", "64"), ("cooldown", "0.5")];
        assert_eq!(queued.query, query.map(|(name, value)| (name, value.to_string())));

        assert_eq!(asked(&["no/such.bin", "/a"]), Err("Error: File not found at no/such.bin".into()));
        let usage = FileUplink.command().try_get_matches_from(["file-uplink", file]).unwrap_err();
        assert_eq!(usage.kind(), groundkit_core::clap::error::ErrorKind::MissingRequiredArgument);
        assert!(FileUplink.command().render_usage().to_string().ends_with("<file-path> <destination>"));
        // A time that cannot be waited is refused before the file is queued; 1e19 s was a panic.
        for timeout in ["-1", "NaN", "inf", "1e19", "1e30"] {
            let refused = asked(&[file, "/a", &format!("--timeout={timeout}")]).unwrap_err();
            assert!(refused.contains("--timeout"), "{refused}");
        }
        assert_eq!(asked(&[file, "/a", "--timeout=1.5"]).unwrap().timeout, Some(Duration::from_millis(1500)));
        // No time given: the wait has no limit of its own, it lasts as long as the uplink progresses.
        assert_eq!(asked(&[file, "/a"]).unwrap().timeout, None);
        for cooldown in ["-1", "NaN", "inf", "1e19", "60.5"] {
            let refused = asked(&[file, "/a", &format!("--file-uplink-cooldown={cooldown}")]).unwrap_err();
            assert!(refused.starts_with("Error starting file uplink: --file-uplink-cooldown"), "{refused}");
        }
    }

    #[test]
    fn the_wait_ends_when_the_uplink_does_not_progress_and_not_after_a_fixed_time() {
        use groundkit_core::serde_json::json;
        let file = |id: &str, state: &str, done: u64| json!({"id": id, "state": state, "done": done, "size": 300_000});
        let queue = |files: &[Value]| json!({"paused": false, "cooldown": 0.05, "files": files});
        let start = tokio::time::Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let limit = stall(None, &queue(&[]));
        assert_eq!(limit, Duration::from_secs_f64(60.05));

        // A file of 300 kB at 5 kB a second: each read of the queue shows more bytes, for longer than the limit.
        let mut progress = Progress::new(start);
        for second in 0..=70 {
            let stalled = progress.stalled(&queue(&[file("1", "transferring", second * 4_000)]), "1", at(second));
            assert_eq!(stalled, Duration::ZERO, "{second}");
        }
        // The bytes stay where they are: the time counts from the last one that changed them.
        let stuck = queue(&[file("1", "transferring", 280_000)]);
        assert_eq!(progress.stalled(&stuck, "1", at(100)), Duration::from_secs(30));
        assert!(progress.stalled(&stuck, "1", at(130)) < limit);
        assert!(progress.stalled(&stuck, "1", at(131)) >= limit);

        // Queued behind another file: the bytes of that one are progress, and so is the turn of this one.
        let mut progress = Progress::new(start);
        let behind = |done| queue(&[file("1", "transferring", done), file("2", "queued", 0)]);
        assert_eq!(progress.stalled(&behind(0), "2", at(0)), Duration::ZERO);
        assert_eq!(progress.stalled(&behind(0), "2", at(50)), Duration::from_secs(50));
        assert_eq!(progress.stalled(&behind(256), "2", at(55)), Duration::ZERO);
        assert_eq!(progress.stalled(&behind(256), "2", at(100)), Duration::from_secs(45));
        let turn = queue(&[file("1", "finished", 300_000), file("2", "transferring", 0)]);
        assert_eq!(progress.stalled(&turn, "2", at(110)), Duration::ZERO);
        // A file after this one says nothing of it, nor does a file before it once this one is being sent.
        let mut progress = Progress::new(start);
        let after = |done| queue(&[file("2", "queued", 0), file("3", "transferring", done)]);
        assert_eq!(progress.stalled(&after(0), "2", at(0)), Duration::ZERO);
        assert_eq!(progress.stalled(&after(4_000), "2", at(61)), Duration::from_secs(61));
        let mut progress = Progress::new(start);
        let both = |done| queue(&[file("1", "transferring", done), file("2", "transferring", 512)]);
        assert_eq!(progress.stalled(&both(0), "2", at(0)), Duration::ZERO);
        assert_eq!(progress.stalled(&both(4_000), "2", at(61)), Duration::from_secs(61));

        // A paused queue shows the same at each read: no progress.
        let mut progress = Progress::new(start);
        let mut paused = queue(&[file("2", "queued", 0)]);
        paused["paused"] = json!(true);
        assert_eq!(progress.stalled(&paused, "2", at(0)), Duration::ZERO);
        assert_eq!(progress.stalled(&paused, "2", at(61)), Duration::from_secs(61));

        // The pause between two packets is added: the one this uplink asked for, else the one of the GDS.
        assert_eq!(stall(Some(30.0), &queue(&[])), Duration::from_secs(90));
        let mut slow = queue(&[]);
        slow["cooldown"] = json!(60.0);
        assert_eq!(stall(None, &slow), Duration::from_secs(120));
        assert_eq!(stall(Some(0.0), &slow), Duration::from_secs(60));
        assert_eq!(stall(None, &json!({})), Duration::from_secs(60));
    }

    #[test]
    fn a_wait_that_ends_says_that_the_file_is_still_queued() {
        use groundkit_core::serde_json::json;
        let entry = |state: &str| json!({"id": "1", "state": state, "done": 75_000, "size": 300_000});
        let said = |limit, state: &str, paused: bool| {
            let queue = json!({"paused": paused, "files": [entry(state)]});
            still_queued("a.bin", limit, Duration::from_secs_f64(60.25), &queue, &entry(state))
        };
        let limit = Some(Duration::from_secs(2));
        assert_eq!(
            said(limit, "queued", false),
            "Error: uplink of 'a.bin' did not complete within 2.0 seconds; it is still queued"
        );
        assert_eq!(
            said(limit, "transferring", false),
            "Error: uplink of 'a.bin' did not complete within 2.0 seconds; it is still being sent (25%)"
        );
        assert_eq!(
            said(None, "transferring", false),
            "Error: no progress of the uplink of 'a.bin' for 60 seconds; it is still being sent (25%)"
        );
        assert_eq!(
            said(None, "queued", true),
            "Error: no progress of the uplink of 'a.bin' for 60 seconds; it is still queued: \
             the uplink queue is paused, `fprime-gk files resume` starts it"
        );
    }

    #[test]
    fn an_unconfirmed_uplink_names_the_receipt_event_of_its_protocol() {
        let fprime = "Error: no 'FileReceived' event received for 'a.bin'; uplink unconfirmed";
        let cfdp = "Error: no 'RxFileTransferCompleted' event received for 'a.bin'; uplink unconfirmed";
        assert_eq!([unconfirmed(false, "for 'a.bin'"), unconfirmed(true, "for 'a.bin'")], [fprime, cfdp]);
    }
}
