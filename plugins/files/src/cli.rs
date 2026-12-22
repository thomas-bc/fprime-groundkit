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
            .subcommand(Command::new("list").about("List the downlinks of this run and the downlinked files"))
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
            .default_value("60")
            .help("Maximum time to wait for the uplink to complete"),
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
    /// How long the uplink is waited for.
    timeout: Duration,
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
    if let Some(cooldown) = args.try_get_one::<f64>("file-uplink-cooldown").ok().flatten() {
        if let Err(Error::Config(wrong)) = crate::cooldown("--file-uplink-cooldown", *cooldown) {
            return Ok(Err(format!("Error starting file uplink: {wrong}")));
        }
        query.push(("cooldown", cooldown.to_string()));
    }
    let seconds = args.try_get_one::<f64>("timeout").ok().flatten().copied().unwrap_or(60.0);
    match groundkit_core::options::seconds("--timeout", seconds) {
        Ok(timeout) => Ok(Ok(Request { name, content, query, timeout })),
        Err(wrong) => Ok(Err(format!("Error: {wrong}"))),
    }
}

/// `fprime-gk file-uplink`: queue the file and follow its entry in the queue until the GDS settles it:
/// `finished` when the flight software confirmed this file, otherwise the state and its reason.
async fn upload(args: &ArgMatches, api: &Client) -> Result<ExitCode> {
    let Request { name, content, query, timeout } = match request(args)? {
        Ok(request) => request,
        Err(refused) => {
            groundkit_core::err!("{refused}");
            return Ok(ExitCode::FAILURE);
        }
    };
    // Read before the file is queued: the events of this uplink come after it.
    let cursor = api.get("/cursor", &[]).await?;
    let after = cursor["seq"].as_str().unwrap_or("0").to_string();
    let deadline = tokio::time::Instant::now() + timeout;

    let query: Vec<_> = query.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let json = match api.post_bytes("/files/uplink", &query, content).await {
        Ok(json) => json,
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
    match wait_sent(api, json["id"].as_str().unwrap_or_default(), &name, cfdp, deadline).await? {
        // With CFDP the GDS matched the event of the transaction of this file: `finished` says it all.
        Some(true) if cfdp => {
            groundkit_core::out!("Flight software confirmed receipt: '{}' for '{name}'", receipt(cfdp));
            Ok(ExitCode::SUCCESS)
        }
        Some(true) => confirmed(api, after, shown).await,
        Some(false) => Ok(ExitCode::FAILURE),
        None => {
            // A paused queue sends nothing: without this the wait ends with no reason.
            let paused = match api.get("/files/uplink", &[]).await {
                Ok(queue) if queue["paused"] == true => {
                    ": the uplink queue is paused, `fprime-gk files resume` starts it"
                }
                _ => "",
            };
            groundkit_core::err!(
                "Error: uplink of '{name}' did not complete within {:?} seconds{paused}",
                timeout.as_secs_f64()
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Follows the queue until every packet of the uplink `id` is sent (`true`) or it ended otherwise, which is
/// said (`false`); `None` at `deadline`.
async fn wait_sent(
    api: &Client,
    id: &str,
    name: &str,
    cfdp: bool,
    deadline: tokio::time::Instant,
) -> Result<Option<bool>> {
    let mut last = None;
    while tokio::time::Instant::now() < deadline {
        let queue = api.get("/files/uplink", &[]).await?;
        let Some(entry) = queue["files"].as_array().into_iter().flatten().find(|t| t["id"] == id) else {
            groundkit_core::err!("Error: '{name}' is no longer tracked by the uplinker");
            return Ok(Some(false));
        };
        let percent = entry["done"].as_u64().unwrap_or(0) * 100 / entry["size"].as_u64().unwrap_or(0).max(1);
        // A state this command line does not know is waited out like one that has not ended.
        match entry["state"].as_str().unwrap_or_default().parse::<TransferState>().ok() {
            Some(TransferState::Transferring) if last != Some(percent) => {
                groundkit_core::out!("Uplinking '{name}': {percent}%");
                last = Some(percent);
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
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(None)
}

/// The uplink is `finished`: the GDS saw the `FileReceived` of this file. Prints that event, found among
/// the events after `after` by the destination it names; events of other transfers say nothing of this one.
async fn confirmed(api: &Client, mut after: String, destination: &str) -> Result<ExitCode> {
    loop {
        let page = api.get("/records", &[("kind", kinds::EVENT), ("after_seq", &after)]).await?;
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
        Err(error) => {
            groundkit_core::err!("error: {}", refusal(error)?);
            return Ok(ExitCode::FAILURE);
        }
    };
    let rows = |list: &Value| {
        for t in list.as_array().into_iter().flatten() {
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
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(line: &[&str]) -> std::result::Result<Request, String> {
        request(&FileUplink.command().get_matches_from([&["file-uplink"], line].concat())).unwrap()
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
        assert_eq!(asked(&[file, "/a", "--timeout=1.5"]).unwrap().timeout, Duration::from_millis(1500));
        for cooldown in ["-1", "NaN", "inf", "1e19", "60.5"] {
            let refused = asked(&[file, "/a", &format!("--file-uplink-cooldown={cooldown}")]).unwrap_err();
            assert!(refused.starts_with("Error starting file uplink: --file-uplink-cooldown"), "{refused}");
        }
    }

    #[test]
    fn an_unconfirmed_uplink_names_the_receipt_event_of_its_protocol() {
        let fprime = "Error: no 'FileReceived' event received for 'a.bin'; uplink unconfirmed";
        let cfdp = "Error: no 'RxFileTransferCompleted' event received for 'a.bin'; uplink unconfirmed";
        assert_eq!([unconfirmed(false, "for 'a.bin'"), unconfirmed(true, "for 'a.bin'")], [fprime, cfdp]);
    }
}
