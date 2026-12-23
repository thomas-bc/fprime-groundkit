//! The command line against a running GDS (CLI-3): `events`, `channels`, `commands`
//! and `command-send`. Everything goes through the
//! public HTTP and WebSocket API (CLI-2); nothing here reads the GDS's own state.

mod api;
mod items;

use api::Order;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use groundkit_client::{block_on, url_arg, Client, Stream};
use groundkit_core::clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::kinds;
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{CliEnv, Dictionary, Error, Manifest, Plugin, Registry, Result, Subcommand};
use items::{Filter, Item};
use std::process::ExitCode;
use std::sync::Arc;

pub struct OnlinePlugin;

impl Plugin for OnlinePlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "online",
            version: env!("CARGO_PKG_VERSION"),
            requires_kinds: vec![kinds::EVENT],
            requires_routes: vec!["commands"],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_subcommand(Arc::new(Records { name: "events", what: "events", kind: kinds::EVENT }))?;
        reg.add_subcommand(Arc::new(Records { name: "channels", what: "channel samples", kind: kinds::CHANNEL }))?;
        reg.add_subcommand(Arc::new(Commands))?;
        reg.add_subcommand(Arc::new(CommandSend))?;
        reg.add_subcommand(Arc::new(SendRaw))
    }
}

/// What was asked for is not done: why, on standard error.
fn not_done(what: &str, missing: impl std::fmt::Display) -> ExitCode {
    groundkit_core::err!("nothing was {what}: {missing}");
    ExitCode::FAILURE
}

fn filter_args() -> [Arg; 4] {
    [
        Arg::new("ids")
            .short('i')
            .long("ids")
            .value_name("ID")
            .num_args(1..)
            .action(ArgAction::Append)
            .value_parser(groundkit_core::clap::value_parser!(u32))
            .help("Only items with one of these identifiers"),
        Arg::new("components")
            .short('c')
            .long("components")
            .value_name("COMP")
            .num_args(1..)
            .action(ArgAction::Append)
            .help("Only items of one of these components (the name without its last part)"),
        Arg::new("search")
            .short('s')
            .long("search")
            .value_name("STRING")
            .help("Only items whose text line contains this, with --json too; the line is searched as decoded, before its control characters are written out"),
        Arg::new("json").short('j').long("json").action(ArgAction::SetTrue).help("Print one JSON object per item"),
    ]
}

fn api(args: &ArgMatches, env: &CliEnv) -> Result<Client> {
    Client::for_cli(args, env, "fprime-gk-cli")
}

fn print(item: &Item, json: bool) {
    // A closed pipe (`fprime-gk events | head`) ends the command, it is not an error.
    groundkit_core::print_line(item.printed(json));
}

/// The dictionary `--dictionary` names on the command line, for the listings: they then need no running GDS.
fn named_dictionary(args: &ArgMatches) -> std::result::Result<Option<Dictionary>, String> {
    let Some(path) = args.try_get_one::<String>("dictionary").ok().flatten() else { return Ok(None) };
    Dictionary::load(std::path::Path::new(path)).map(Some).map_err(|e| e.to_string())
}

/// The dictionary the names are listed from: the one `--dictionary` names, else the one of the running GDS.
async fn dictionary_of(api: &Client, given: Option<Dictionary>) -> Result<Dictionary> {
    if let Some(dictionary) = given {
        return Ok(dictionary);
    }
    api.check_version().await?;
    Ok(api.dictionary().await?)
}

/// `fprime-gk events` and `fprime-gk channels`.
struct Records {
    name: &'static str,
    what: &'static str,
    kind: &'static str,
}

impl Subcommand for Records {
    fn command(&self) -> Command {
        Command::new(self.name)
            .about(format!("Print the {} a running GDS receives, as they arrive", self.what))
            .arg(url_arg())
            .arg(
                Arg::new("list")
                    .long("list")
                    .action(ArgAction::SetTrue)
                    .help("List the definitions of the dictionary, sorted by identifier, and exit"),
            )
            .args(filter_args())
            .arg(
                Arg::new("history")
                    .short('H')
                    .long("history")
                    .action(ArgAction::SetTrue)
                    .help("Start with what the GDS already holds, then continue with what arrives"),
            )
            .arg(
                Arg::new("no-follow")
                    .long("no-follow")
                    .action(ArgAction::SetTrue)
                    .requires("history")
                    .help("With --history: stop after what the GDS already holds; with --timeout too, exit 1 when none of it matched"),
            )
            .arg(
                Arg::new("order")
                    .long("order")
                    .value_name("ORDER")
                    .value_parser(["flight", "received"])
                    .default_value("flight")
                    .help("Print in the order of the flight times, within 1000 items, or in the order the GDS received the items; the lines of --json are in the same order"),
            )
            .arg(
                Arg::new("timeout")
                    .short('t')
                    .long("timeout")
                    .value_name("SECONDS")
                    .value_parser(groundkit_core::clap::value_parser!(f64))
                    .allow_negative_numbers(true)
                    .help("Wait at most this long for the next matching item, print it and exit; 0 takes it from what the GDS already holds or fails [default: follow until interrupted]"),
            )
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary", "bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let listing = args.get_flag("list");
        let given = match named_dictionary(args) {
            Ok(given) => given.filter(|_| listing),
            Err(missing) => return Ok(not_done(if listing { "listed" } else { "read" }, missing)),
        };
        let api = api(args, env)?;
        let filter = Filter::from(args);
        let json = args.get_flag("json");
        let received = args.get_one::<String>("order").is_some_and(|order| order == "received");
        let order = if received { Order::Received } else { Order::Flight };
        let timeout = args.get_one::<f64>("timeout").copied();
        let timeout = timeout.map(|seconds| groundkit_core::options::seconds("--timeout", seconds)).transpose()?;
        block_on(async {
            if listing {
                let dictionary = dictionary_of(&api, given).await?;
                let definitions =
                    if self.kind == kinds::EVENT { items::events(&dictionary) } else { items::channels(&dictionary) };
                definitions.iter().filter(|item| filter.accepts(item)).for_each(|item| print(item, json));
                return Ok(ExitCode::SUCCESS);
            }
            api.check_version().await?;
            // The cursor is read before anything else, so nothing falls between the
            // stored records and the live ones (API-6).
            let cursor = api.get("/cursor", &[]).await?;
            let now = groundkit_client::seq(&cursor["seq"])
                .ok_or_else(|| Error::Server("the cursor has no sequence number".into()))?;
            let mut after = if args.get_flag("history") { 0 } else { now };
            let shown = std::cell::Cell::new(false);
            // Said on standard error, as for a command of which nothing was reported.
            let none = |within: &str| not_done("found", format!("no {} matched{within}", self.what));
            // The filter is applied before a record is held for ordering; only what it keeps is printed.
            let accepts = |record: &Value| filter.accepts(&Item::from_record(record));
            let mut on_record = |record: &Value| {
                shown.set(true);
                print(&Item::from_record(record), json);
            };
            if args.get_flag("no-follow") {
                api::history(&api, self.kind, order, &mut after, Some(now), &accepts, &mut on_record).await?;
                // With a time, nothing found is a failure here too: there is nothing to wait for.
                let missed = timeout.is_some() && !shown.get();
                return Ok(if missed { none(" among those the GDS holds") } else { ExitCode::SUCCESS });
            }
            if timeout.is_some() {
                // What the GDS already holds is read whole, whatever the time given: the time is for what
                // has not arrived yet, and zero waits for nothing.
                let mut first = |record: &Value| {
                    if !shown.get() {
                        on_record(record);
                    }
                };
                api::history(&api, self.kind, order, &mut after, None, &accepts, &mut first).await?;
                if shown.get() {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            let mut taken = |record: &Value| {
                on_record(record);
                timeout.is_some()
            };
            let follow = api::follow(&api, self.kind, order, None, &mut after, &accepts, &mut taken);
            let limit = async {
                match timeout {
                    Some(limit) => tokio::time::sleep(limit).await,
                    None => std::future::pending().await,
                }
            };
            // Not a branch of the `select!`: `print` waits for the reader of standard output.
            groundkit_core::exit_on_interrupt().map_err(Error::Io)?;
            tokio::select! {
                result = follow => result.map(|()| ExitCode::SUCCESS),
                // Nothing in time is a failure, so that a script can wait for an event.
                () = limit => Ok(match timeout {
                    Some(limit) if !shown.get() => none(&format!(" in {} s", limit.as_secs_f64())),
                    _ => ExitCode::SUCCESS,
                }),
            }
        })?
    }
}

/// The commands of `dictionary` that the filters accept.
fn list_commands(args: &ArgMatches, dictionary: &Dictionary) -> ExitCode {
    let filter = Filter::from(args);
    let json = args.get_flag("json");
    items::commands(dictionary).iter().filter(|item| filter.accepts(item)).for_each(|item| print(item, json));
    ExitCode::SUCCESS
}

/// `fprime-gk commands`: the same listing as `command-send --list`.
struct Commands;

impl Subcommand for Commands {
    fn command(&self) -> Command {
        Command::new("commands")
            .about("List the commands of the dictionary of a running GDS, or of --dictionary, sorted by opcode")
            .arg(url_arg())
            .args(filter_args())
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary", "bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let given = match named_dictionary(args) {
            Ok(given) => given,
            Err(missing) => return Ok(not_done("listed", missing)),
        };
        let api = api(args, env)?;
        block_on(async { Ok(list_commands(args, &dictionary_of(&api, given).await?)) })?
    }
}

/// `fprime-gk command-send`.
struct CommandSend;

impl Subcommand for CommandSend {
    fn command(&self) -> Command {
        Command::new("command-send")
            .about("Send a command through a running GDS")
            .arg(url_arg())
            .arg(
                Arg::new("command-name")
                    .required_unless_present("list")
                    .help("Full name of the command, \"<component>.<name>\""),
            )
            .arg(
                Arg::new("arguments")
                    .long("arguments")
                    .value_name("ARGUMENT")
                    .num_args(0..)
                    .action(ArgAction::Append)
                    .allow_negative_numbers(true)
                    .help("The arguments of the command, in order; one that starts with a dash and is no number is written --arguments=VALUE. An array or a structure is JSON text, each member in the forms of a value given alone (\"NaN\", \"Infinity\", an integer as a number or as text)"),
            )
            .arg(
                Arg::new("dry-run")
                    .long("dry-run")
                    .action(ArgAction::SetTrue)
                    .help("Check and encode the command, print its packet in hexadecimal, send nothing"),
            )
            .arg(
                Arg::new("wait")
                    .long("wait")
                    .value_name("SECONDS")
                    .num_args(0..=1)
                    .default_missing_value("10")
                    .value_parser(groundkit_core::clap::value_parser!(f64))
                    .conflicts_with_all(["dry-run", "list"])
                    .help(
                        "Wait for the flight software to report the command completed or failed, at most this long \
                         [default: 10], and print that event: exit 0 when completed, 1 on an error or when nothing \
                         came. The event names the opcode, not the send: sends of the same command are answered in \
                         order, and another sender of it at the same time can make the answer wrong",
                    ),
            )
            .arg(
                Arg::new("deadline")
                    .long("deadline")
                    .value_name("SECONDS")
                    .value_parser(groundkit_core::clap::value_parser!(f64))
                    .allow_negative_numbers(true)
                    .conflicts_with_all(["dry-run", "list"])
                    .help(
                        "Drop the command when the GDS could not write it to the link within this long of \
                         receiving it, at most 10 [default: 10]: it is refused and nothing is sent later",
                    ),
            )
            .arg(
                Arg::new("list")
                    .long("list")
                    .action(ArgAction::SetTrue)
                    .help("List the commands instead (same as `commands`)"),
            )
            // A filter selects among what is listed: with a command to send it would be dropped.
            .args(filter_args().map(|arg| if arg.get_id() == "json" { arg } else { arg.requires("list") }))
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary", "bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let listing = args.get_flag("list");
        let name = args.get_one::<String>("command-name");
        let given = match named_dictionary(args) {
            Ok(given) => given.filter(|_| listing),
            Err(missing) => return Ok(not_done(if listing { "listed" } else { "sent" }, missing)),
        };
        let api = api(args, env)?;
        let json = args.get_flag("json");
        let arguments: Vec<&String> = args.get_many::<String>("arguments").map(Iterator::collect).unwrap_or_default();
        let dry_run = args.get_flag("dry-run");
        let wait = args.get_one::<f64>("wait").map(|s| groundkit_core::options::seconds("--wait", *s)).transpose()?;
        let unknown = |name: &str, commands: &[Item]| {
            groundkit_core::err!("{name} is not a known command");
            let similar: Vec<String> = items::similar(name, commands).iter().map(|s| format!("'{s}'")).collect();
            if !similar.is_empty() {
                groundkit_core::err!("Similar known commands: [{}]", similar.join(", "));
            }
            ExitCode::FAILURE
        };
        block_on(async {
            let Some(name) = name.filter(|_| !listing) else {
                return Ok(list_commands(args, &dictionary_of(&api, given).await?));
            };
            api.check_version().await?;
            // The wait reads what is stored of the earlier sends: a storage that refuses that read is said
            // before the send, not after it, where a command that was sent would be reported as not answered.
            if wait.is_some() && !dry_run {
                let stored = [("kind", kinds::COMMAND), ("limit", "1")];
                api.get("/records", &stored).await.map_err(|refused| {
                    Error::Server(format!("{refused}: {name} was not sent, since --wait reads what is stored"))
                })?;
            }
            let body = json!({"name": name, "args": arguments});
            let deadline = args.get_one::<f64>("deadline").map(f64::to_string);
            let query: &[(&str, &str)] = match &deadline {
                _ if dry_run => &[("dry_run", "true")],
                Some(seconds) => &[("deadline", seconds)],
                None => &[],
            };
            // Opened before the send, for what follows from now on: a record that storage does not keep is
            // given to the streams that are open and can not be read afterwards.
            // `from` is the last record made before the send, read once the streams are open: every later
            // one is on them.
            let mut streams = match wait {
                Some(_) => {
                    let streams = (api.stream(kinds::COMMAND, None).await?, api.stream(kinds::EVENT, None).await?);
                    let cursor = api.get("/cursor", &[]).await?;
                    let from = groundkit_client::seq(&cursor["seq"])
                        .ok_or_else(|| Error::Server("the GDS did not answer with its last record".into()))?;
                    Some((streams.0, streams.1, from))
                }
                None => None,
            };
            match api.post("/commands", query, &body).await {
                Ok(answer) if json && dry_run => groundkit_core::print_line(&answer.to_string()),
                Ok(answer) if dry_run => {
                    groundkit_core::out!("{}", api::hex(answer["packet"].as_str().unwrap_or_default())?)
                }
                Ok(sent) => {
                    if let (Some(limit), Some(streams)) = (wait, streams.take()) {
                        return match tokio::time::timeout(limit, outcome(&api, streams, &sent, limit)).await {
                            // The command is on the link: an error of the wait is not one of the send.
                            Ok(Err(error)) => Ok(not_done(
                                "reported",
                                format!("{name} was sent, its outcome could not be followed: {error}"),
                            )),
                            Ok(Ok(event)) => {
                                print(&Item::from_record(&event), json);
                                Ok(if completed(&event) { ExitCode::SUCCESS } else { ExitCode::FAILURE })
                            }
                            Err(_) => Ok(not_done(
                                "reported",
                                format!(
                                    "{name} was sent, the flight software said nothing of it in {} s",
                                    limit.as_secs_f64()
                                ),
                            )),
                        };
                    }
                }
                Err(error) => {
                    let dictionary = api.dictionary().await?;
                    let commands = items::commands(&dictionary);
                    let Some(command) = commands.iter().find(|c| c.name == *name) else {
                        return Ok(unknown(name, &commands));
                    };
                    groundkit_core::err!("{error}");
                    eprint!("{}", command.printed(false));
                    return Ok(ExitCode::FAILURE);
                }
            }
            Ok(ExitCode::SUCCESS)
        })?
    }
}

fn completed(event: &Value) -> bool {
    event["body"]["name"].as_str().is_some_and(|name| name.ends_with(".OpCodeCompleted"))
}

/// The opcode of a command record that was written to the link, or of the event that says how a command ended.
fn opcode_of(record: &Value) -> Option<u64> {
    if record["kind"] == kinds::COMMAND {
        return record["id"].as_u64().filter(|_| record["body"]["outcome"] == "sent");
    }
    let name = record["body"]["name"].as_str()?;
    // The argument was named `Opcode` before F Prime 4.
    let args = &record["body"]["args"];
    // `InvalidCommand`: the dispatcher knows no such opcode, and says nothing else of it.
    let ended = [".OpCodeCompleted", ".OpCodeError", ".InvalidCommand"].iter().any(|end| name.ends_with(end));
    args.get("opcode").or_else(|| args.get("Opcode")).and_then(Value::as_u64).filter(|_| ended)
}

/// Of the sends of `opcode` that the GDS recorded in the `limit` before the one it recorded at `sent_at`
/// with the sequence number `before`, those that no outcome answered yet.
async fn sends_ahead(
    api: &Client,
    opcode: u64,
    sent_at: groundkit_core::Timestamp,
    limit: std::time::Duration,
    before: u64,
) -> Result<u64> {
    let from = sent_at.0.saturating_sub(i64::try_from(limit.as_micros()).unwrap_or(i64::MAX)).to_string();
    // Up to the time of this send: one recorded with a later time, by a clock that was put back since, is
    // not earlier, and would be counted for as long as the clock has not passed it. `to` is exclusive.
    let to = sent_at.0.saturating_add(1).to_string();
    let before = before.to_string();
    let kinds = format!("{},{}", kinds::COMMAND, kinds::EVENT);
    let (mut ahead, mut after) = (0u64, "0".to_string());
    loop {
        let query =
            [("kind", kinds.as_str()), ("from", &from), ("to", &to), ("before_seq", &before), ("after_seq", &after)];
        let page = api.get("/records", &query).await?;
        for earlier in page["records"].as_array().into_iter().flatten() {
            match (opcode_of(earlier) == Some(opcode), earlier["kind"] == kinds::COMMAND) {
                (true, true) => ahead += 1,
                (true, false) => ahead = ahead.saturating_sub(1),
                _ => {}
            }
        }
        match groundkit_client::seq(&page["next"]) {
            Some(next) => after = next.to_string(),
            None => break,
        }
    }
    Ok(ahead)
}

/// The event by which the flight software says how the command of the answer `sent` of `POST /commands`
/// ended. The event names the opcode and not the send, so the sends are counted: of the sends of this
/// opcode in the `limit` before this one, those that no `OpCodeCompleted`, `OpCodeError` or `InvalidCommand` answered yet
/// take the next ones, and this send takes the one after. Whoever else sends the opcode at the same time
/// (a sequence on board, another ground system) makes it wrong, and so does an earlier send that storage
/// did not keep. `streams` are those of the commands and of the events, opened before the send, and `from`
/// the last record made before it. The GDS numbers a send after it wrote it to the link, so the answer of
/// flight software can have a number before the one of its send: the events are read from `from`, and the
/// sends of this opcode that the GDS numbered between `from` and this one are ahead of it too.
async fn outcome(
    api: &Client,
    (commands, events, from): (Stream, Stream, u64),
    sent: &Value,
    limit: std::time::Duration,
) -> Result<Value> {
    let lost = || Error::Server("the GDS did not answer with the record of the command it sent".into());
    let at = groundkit_client::seq(&sent["seq"]).ok_or_else(lost)?;
    // The record of the send, and the sends numbered since `from` before it.
    let from = from.min(at - 1);
    let (mut this, mut record, mut since) = (from, Value::Null, Vec::new());
    api::follow(api, kinds::COMMAND, Order::Flight, Some(commands), &mut this, &|_| true, &mut |stored: &Value| {
        match groundkit_client::seq(&stored["seq"]) {
            Some(seq) if seq == at => record = stored.clone(),
            Some(seq) if seq < at => since.push(opcode_of(stored)),
            _ => {}
        }
        !record.is_null()
    })
    .await?;
    let sent_at = record["ground_time"].as_str().and_then(groundkit_core::Timestamp::from_iso);
    let (Some(opcode), Some(sent_at), true) = (opcode_of(&record), sent_at, record["entity"] == sent["entity"]) else {
        return Err(lost());
    };
    let mut ahead = sends_ahead(api, opcode, sent_at, limit, from + 1).await?;
    ahead += since.iter().filter(|other| **other == Some(opcode)).count() as u64;
    let mut after = from;
    let mut found = Value::Null;
    // Counted in the order given, of flight times: only the events of this opcode are held for it.
    let answers = |event: &Value| opcode_of(event) == Some(opcode);
    api::follow(api, kinds::EVENT, Order::Flight, Some(events), &mut after, &answers, &mut |event: &Value| {
        if ahead > 0 {
            ahead -= 1;
            return false;
        }
        found = event.clone();
        true
    })
    .await?;
    Ok(found)
}

/// The bytes a text of hexadecimal digits names: `0x` before a group and the spaces between groups are
/// left out, as in `0xDEADBEEF`, `de ad be ef`, `0xDE 0xAD`. Each group is whole bytes by itself.
fn hex_bytes(text: &str) -> std::result::Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for group in text.split_whitespace() {
        let digits = group.strip_prefix("0x").or_else(|| group.strip_prefix("0X")).unwrap_or(group);
        match groundkit_core::unhex(digits) {
            Ok(more) => bytes.extend(more),
            Err(Some(other)) => return Err(format!("{other:?} is not a hexadecimal digit")),
            Err(None) => return Err(format!("the group {group:?} is not a whole number of bytes")),
        }
    }
    Ok(bytes)
}

/// `fprime-gk send-raw`: bytes sent as one packet, framed and nothing else.
struct SendRaw;

impl Subcommand for SendRaw {
    fn command(&self) -> Command {
        Command::new("send-raw")
            .about("Send bytes through a running GDS as one packet: framed, not serialized any further")
            .arg(url_arg())
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .action(ArgAction::SetTrue)
                    .help("Print the bytes in hexadecimal before they are sent"),
            )
            .arg(
                Arg::new("bin-path")
                    .long("bin-path")
                    .value_name("PATH")
                    .help("Regular file holding the bytes to send; a pipe or a device is refused"),
            )
            .group(groundkit_core::clap::ArgGroup::new("bytes").args(["bin-path", "hex-string"]).required(true))
            .arg(Arg::new("hex-string").long("hex-string").value_name("HEX").help(
                "The bytes to send in hexadecimal (0xDEADBEEF, deadbeef, \"de ad be ef\"); each group between \
                 spaces is a whole number of bytes",
            ))
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary", "bind"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let data = match (args.get_one::<String>("bin-path"), args.get_one::<String>("hex-string")) {
            (None, None) | (Some(_), Some(_)) => unreachable!("clap requires one of the two"),
            (Some(path), None) => {
                groundkit_core::offline::read_file(std::path::Path::new(path)).map_err(|e| format!("binary file {e}"))
            }
            (None, Some(text)) => hex_bytes(text).map_err(|e| format!("hex string {text:?}: {e}")),
        };
        // No bytes is no packet.
        let data = match data {
            Ok(data) if data.is_empty() => return Ok(not_done("sent", "there are no bytes to send")),
            Ok(data) => data,
            Err(missing) => return Ok(not_done("sent", missing)),
        };
        let api = api(args, env)?;
        block_on(async {
            api.check_version().await?;
            if let Some(path) = args.get_one::<String>("bin-path") {
                groundkit_core::out!("Read {} bytes from {path}", data.len());
            }
            if args.get_flag("verbose") {
                groundkit_core::out!("Sending {} bytes of raw data: {}", data.len(), groundkit_core::hex(&data));
            }
            api.post("/raw", &[], &json!({"data": STANDARD.encode(&data)})).await?;
            Ok(ExitCode::SUCCESS)
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexadecimal_text_names_bytes() {
        assert_eq!(hex_bytes("0xDEADBEEF"), Ok(vec![0xde, 0xad, 0xbe, 0xef]));
        assert_eq!(hex_bytes(" de ad 0Xbe 0xef "), Ok(vec![0xde, 0xad, 0xbe, 0xef]));
        assert_eq!(hex_bytes(""), Ok(Vec::new()));
        for text in ["abc", "zz", "100x20", "-1", "0x0"] {
            assert!(hex_bytes(text).is_err(), "{text}");
        }
    }

    #[test]
    fn each_group_of_hexadecimal_digits_is_whole_bytes() {
        assert_eq!(hex_bytes("0x01 0X02 0304"), Ok(vec![1, 2, 3, 4]));
        // Two odd groups are not the bytes their joined digits would make, nor is `0x` taken twice.
        for text in ["0x1 0x2", "d e a d", "abc d", "0x0xAB"] {
            assert!(hex_bytes(text).is_err(), "{text}");
        }
        assert_eq!(hex_bytes("de 0x1").unwrap_err(), "the group \"0x1\" is not a whole number of bytes");
    }

    /// A stand-in for the GDS that holds `records`: `/records` with the time and sequence bounds of the API.
    async fn stored(records: Vec<Value>) -> Client {
        use groundkit_core::axum::extract::Query;
        use std::collections::HashMap;
        let page = move |Query(query): Query<HashMap<String, String>>| async move {
            let bound = |key: &str, least: i64| query.get(key).map_or(least, |value| value.parse().unwrap());
            let (from, to) = (bound("from", i64::MIN), bound("to", i64::MAX));
            let (after, before) = (bound("after_seq", 0), bound("before_seq", i64::MAX));
            let kept = |record: &&Value| {
                let (seq, time) = (record["seq"].as_i64().unwrap(), record["ground_time"].as_i64().unwrap());
                after < seq && seq < before && from <= time && time < to
            };
            let kept: Vec<&Value> = records.iter().filter(kept).collect();
            groundkit_core::axum::Json(json!({"records": kept, "next": null}))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Client::new(format!("http://{}/api/v1", listener.local_addr().unwrap()), "test".into());
        let router =
            groundkit_core::axum::Router::new().route("/api/v1/records", groundkit_core::axum::routing::get(page));
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });
        api
    }

    #[tokio::test]
    async fn a_send_recorded_with_a_later_time_is_not_ahead_of_this_one() {
        const SECOND: i64 = 1_000_000;
        let now = 1_800_000_000 * SECOND;
        let send = |seq: u64, time: i64| json!({"seq": seq, "ground_time": time, "kind": kinds::COMMAND, "id": 0x100, "body": {"outcome": "sent"}});
        // The clock of the GDS was three days ahead when it recorded the first send, which nothing answered,
        // and was put back since. The second is one second old and not answered yet; the fourth is this one.
        let records = vec![send(1, now + 3 * 86400 * SECOND), send(2, now - SECOND), send(3, now - 60 * SECOND)];
        let api = stored(records).await;
        let limit = std::time::Duration::from_secs(10);
        assert_eq!(sends_ahead(&api, 0x100, groundkit_core::Timestamp(now), limit, 4).await.unwrap(), 1);
        // A send recorded in the same microsecond as this one, before it, is ahead of it.
        let api = stored(vec![send(1, now)]).await;
        assert_eq!(sends_ahead(&api, 0x100, groundkit_core::Timestamp(now), limit, 2).await.unwrap(), 1);
    }

    /// `command-send --wait` against a stand-in for a GDS whose storage has failed: the send and its
    /// completion are given once, at the send, to the streams open then, and nothing is stored.
    #[test]
    fn a_wait_takes_an_outcome_that_storage_did_not_keep() {
        use groundkit_core::axum::extract::ws::{Message, WebSocketUpgrade};
        use groundkit_core::axum::extract::Query;
        use groundkit_core::axum::routing::get;
        use groundkit_core::axum::Json;
        use std::collections::HashMap;
        let (live, _) = tokio::sync::broadcast::channel::<Value>(2);
        let at_send = live.clone();
        let stream = move |Query(query): Query<HashMap<String, String>>, upgrade: WebSocketUpgrade| async move {
            let mut live = live.subscribe();
            upgrade.on_upgrade(move |mut socket| async move {
                let text = |message: Value| Message::Text(message.to_string().into());
                socket.send(text(json!({"type": "live", "seq": "1"}))).await.unwrap();
                while let Ok(record) = live.recv().await {
                    if !query.contains_key("after_seq") && query["kind"].split(',').any(|kind| record["kind"] == kind) {
                        socket.send(text(json!({"type": "record", "record": record}))).await.unwrap();
                    }
                }
            })
        };
        let post = move || async move {
            let time = "2027-01-15T08:00:00.000000Z";
            let flight_time = json!({"seconds": 102, "microseconds": 0});
            let send = json!({"seq": "2", "ground_time": time, "kind": kinds::COMMAND, "id": 0x100,
                "entity": "T.c.NO_OP", "stored": false, "body": {"outcome": "sent"}});
            let completion = json!({"seq": "3", "ground_time": time, "kind": kinds::EVENT, "flight_time": flight_time,
                "stored": false, "body": {"name": "T.d.OpCodeCompleted", "args": {"opcode": 0x100}}});
            // Without a stream open, nothing takes them.
            let _ = (at_send.send(send), at_send.send(completion));
            Json(json!({"seq": "2", "entity": "T.c.NO_OP"}))
        };
        let router = groundkit_core::axum::Router::new()
            .route("/api/v1/version", get(|| async { Json(json!({"api": 1})) }))
            .route("/api/v1/cursor", get(|| async { Json(json!({"seq": "1"})) }))
            .route("/api/v1/records", get(|| async { Json(json!({"records": [], "next": null})) }))
            .route("/api/v1/commands", groundkit_core::axum::routing::post(post))
            .route("/api/v1/stream", get(stream));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                groundkit_core::axum::serve(listener, router).await.unwrap()
            })
        });
        let (config, registry) = (groundkit_core::Config::default(), groundkit_core::Registry::default());
        let unused = || groundkit_core::Error::Invalid("unused".into());
        let env = CliEnv {
            config: &config,
            registry: &registry,
            dictionary: &|| Err(unused()),
            storage: &|| Err(unused()),
            client: &|| Err(unused()),
        };
        let line = ["command-send", "--url", &url, "T.c.NO_OP", "--wait", "30", "--json"];
        let ended = CommandSend.run(&CommandSend.command().get_matches_from(line), &env).unwrap();
        assert_eq!(
            format!("{ended:?}"),
            format!("{:?}", ExitCode::SUCCESS),
            "the outcome is on the streams opened before the send"
        );
    }
}
