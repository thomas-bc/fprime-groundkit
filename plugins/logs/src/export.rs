//! `event.log`, `channel.log` and `command.log` of a stored run: one line per record, in the columns of the
//! files the Python GDS writes. By `fprime-gk export-logs`, and for the run that ends when a GDS stops.

use groundkit_core::clap::{value_parser, Arg, ArgMatches, Command};
use groundkit_core::serde_json::Value;
use groundkit_core::{AfterStop, CliEnv, Error, Query, Record, Result, Storage, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tokio::io::AsyncWriteExt;

/// The record kind of each file.
pub const FILES: [(&str, &str); 3] =
    [("fprime.event", "event.log"), ("fprime.channel", "channel.log"), ("fprime.command", "command.log")];

/// Records read from storage at a time: few enough that `export` is back at a point where a stop can end it,
/// and it removes the files it began, well within the time the stop then waits for that.
const PAGE: u32 = 1_000;

/// The file of `FILES` a record goes to and its line: ground time, flight time, name, identifier, then the
/// severity and the text (event), the value (channel) or the arguments (command). `None` for a record of
/// another kind and for a command that was not sent. Control characters are written out: one record, one line.
pub fn csv_line(record: &Record) -> Option<(usize, String)> {
    let file = FILES.iter().position(|(kind, _)| *kind == record.kind)?;
    let text = |key: &str| record.body.get(key).and_then(Value::as_str).unwrap_or_default();
    let last = match file {
        0 => format!("{},{}", text("severity"), text("display_text")),
        1 => text("display_text").to_string(),
        _ if text("outcome") != "sent" => return None,
        _ => record.body.get("args").map(Value::to_string).unwrap_or_default(),
    };
    let flight = record.flight_time.map(|t| format!("({}({})-{}:{})", t.base, t.context, t.seconds, t.microseconds));
    let line = format!(
        "{},{},{},{},{last}",
        record.ground_time.to_iso(),
        flight.unwrap_or_default(),
        text("name"),
        record.id.map(|id| id.to_string()).unwrap_or_default(),
    );
    Some((file, groundkit_core::visible(&line).into_owned()))
}

/// The files while they are written, `<name>.tmp` in the directory: removed unless `export` ends well.
struct Unfinished(Vec<PathBuf>);

impl Drop for Unfinished {
    // On the thread that drops it, so that whoever waits for an export that failed or was ended (a stop)
    // has waited for the files to be gone.
    fn drop(&mut self) {
        self.0.iter().for_each(|path| drop(std::fs::remove_file(path)));
    }
}

fn at(path: &Path, e: std::io::Error) -> Error {
    Error::Io(std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// Write the three files of run `run` in `dir`; the number of lines of each. Each file is written under
/// another name and takes its own when all three are complete: a file there is whole, also after a failure.
pub async fn export(storage: &dyn Storage, run: u32, dir: &Path) -> Result<[u64; 3]> {
    let mut unfinished = Unfinished(Vec::new());
    let mut files = Vec::new();
    for (_, name) in FILES {
        let path = dir.join(format!("{name}.tmp"));
        unfinished.0.push(path.clone());
        files.push(tokio::fs::File::create(&path).await.map_err(|e| at(&path, e))?);
    }
    let kinds = FILES.iter().map(|(kind, _)| kind.to_string()).collect();
    let mut query = Query { kinds, run: Some(run), limit: PAGE, ..Default::default() };
    let mut lines = [0; 3];
    loop {
        let page = storage.query(&query).await?;
        let mut text = [String::new(), String::new(), String::new()];
        for (file, line) in page.records.iter().filter_map(csv_line) {
            text[file] += &line;
            text[file].push('\n');
            lines[file] += 1;
        }
        for ((file, text), path) in files.iter_mut().zip(&text).zip(&unfinished.0) {
            file.write_all(text.as_bytes()).await.map_err(|e| at(path, e))?;
        }
        match page.next {
            Some(next) => query.after_seq = Some(next),
            None => break,
        }
    }
    for (file, path) in files.iter_mut().zip(&unfinished.0) {
        file.flush().await.map_err(|e| at(path, e))?;
        file.sync_all().await.map_err(|e| at(path, e))?;
    }
    for ((_, name), path) in FILES.iter().zip(&unfinished.0) {
        tokio::fs::rename(path, dir.join(name)).await.map_err(|e| at(path, e))?;
    }
    unfinished.0.clear();
    Ok(lines)
}

/// The export of the run that ends, into its log directory.
pub(crate) fn after_stop() -> AfterStop {
    AfterStop {
        failed: "event.log, channel.log and command.log are not written, \
                 `fprime-gk export-logs --database <gk-run.db of the run>` writes them",
        run: std::sync::Arc::new(|stopped| {
            Box::pin(async move { export(&*stopped.storage, stopped.run.run, &stopped.run_dir).await.map(drop) })
        }),
    }
}

pub(crate) struct ExportLogs;

impl Subcommand for ExportLogs {
    fn command(&self) -> Command {
        Command::new("export-logs")
            .about("Write event.log, channel.log and command.log of a stored run, as the Python GDS has them")
            .long_about(
                "Write event.log, channel.log and command.log of a run stored in --database: one line per record, \
                 in the columns of the files the Python GDS writes (the differences: \
                 https://github.com/thomas-bc/fprime-groundkit/blob/main/docs/migrating-from-fprime-gds.md). A GDS that stops in order has written them in its run directory; this writes them \
                 for a GDS that was killed, for another run of the database, or again. No GDS is needed, and one \
                 that runs on the database is not disturbed. A file is written whole or not at all, and replaces \
                 the one of that name: without --run, in a database of several runs, the files of the last run \
                 replace those of an earlier one, and standard error names the run exported.",
            )
            .arg(
                Arg::new("run")
                    .long("run")
                    .value_name("NUMBER")
                    .value_parser(value_parser!(u32))
                    .help("The run to export [default: the last run of the database]"),
            )
            .arg(Arg::new("output").long("output").value_name("DIR").value_parser(value_parser!(PathBuf)).help(
                "Where the files are written, made when it is not there [default: the directory of the database]",
            ))
    }

    fn honours(&self) -> &'static [&'static str] {
        &["database", "storage"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let Some(database) = env.config.database.as_deref() else {
            return Err(Error::Config("export-logs needs --database <gk-run.db>".into()));
        };
        let dir = match (args.get_one::<PathBuf>("output"), database.parent()) {
            (Some(output), _) => output.clone(),
            (None, Some(beside)) if beside != Path::new("") => beside.to_path_buf(),
            (None, _) => PathBuf::from("."),
        };
        let (storage, last) = (env.storage)()?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(Error::Io)?;
        let exported = runtime.block_on(async {
            let run = args.get_one::<u32>("run").copied().unwrap_or(last.run);
            let exported = match storage.runs().await {
                Ok(runs) if runs.iter().any(|r| r.run == run) => {
                    let made = tokio::fs::create_dir_all(&dir).await.map_err(|e| at(&dir, e));
                    let lines = match made {
                        Ok(()) => export(&*storage, run, &dir).await,
                        Err(e) => Err(e),
                    };
                    lines.map(|lines| (run, lines, runs.len()))
                }
                Ok(_) => Err(Error::Invalid(format!("the database has no run {run}"))),
                Err(e) => Err(e),
            };
            let _ = storage.close().await;
            exported
        });
        let (run, lines, runs) = exported?;
        for ((_, name), lines) in FILES.iter().zip(lines) {
            groundkit_core::out!("{}: {lines} lines (run {run})", dir.join(name).display());
        }
        // The files of an earlier run in that directory were replaced: say which run these are.
        if runs > 1 && !args.contains_id("run") {
            groundkit_core::err!(
                "run {run} was exported, the last of the {runs} runs of the database: --run <number> exports another"
            );
        }
        Ok(ExitCode::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::serde_json::json;
    use groundkit_core::{FlightTime, Timestamp};

    fn record(kind: &str, id: u32, flight: bool, body: Value) -> Record {
        let flight_time = flight.then_some(FlightTime { base: 2, context: 0, seconds: 5, microseconds: 42 });
        Record {
            seq: 7,
            run: 1,
            ground_time: Timestamp(1_000_000),
            kind: kind.into(),
            flight_time,
            id: Some(id),
            entity: None,
            stored: true,
            raw: Default::default(),
            meta: Default::default(),
            body,
        }
    }

    #[test]
    fn each_kind_has_the_columns_of_the_python_gds() {
        let event = json!({"name": "a.b.E", "severity": "ACTIVITY_HI", "args": {"x": 1}, "display_text": "x is 1"});
        let line = "1970-01-01T00:00:01.000000Z,(2(0)-5:42),a.b.E,16,ACTIVITY_HI,x is 1";
        assert_eq!(csv_line(&record("fprime.event", 16, true, event)), Some((0, line.into())));
        let channel = json!({"name": "a.b.C", "value": 2, "display_text": "2 V"});
        let line = "1970-01-01T00:00:01.000000Z,(2(0)-5:42),a.b.C,17,2 V";
        assert_eq!(csv_line(&record("fprime.channel", 17, true, channel)), Some((1, line.into())));
        let command = json!({"name": "a.b.DO", "opcode": 18, "args": {"text": "hello"}, "outcome": "sent"});
        let line = r#"1970-01-01T00:00:01.000000Z,,a.b.DO,18,{"text":"hello"}"#;
        assert_eq!(csv_line(&record("fprime.command", 18, false, command)), Some((2, line.into())));
    }

    #[test]
    fn a_record_is_one_line_and_a_comma_of_its_text_is_kept() {
        let event = json!({"name": "a.b.E", "severity": "WARNING_LO", "display_text": "one, two\nthree\\"});
        let line = "1970-01-01T00:00:01.000000Z,,a.b.E,16,WARNING_LO,one, two\\nthree\\\\";
        assert_eq!(csv_line(&record("fprime.event", 16, false, event)), Some((0, line.into())));
    }

    #[test]
    fn a_command_that_was_not_sent_and_a_record_of_another_kind_have_no_line() {
        let refused = json!({"name": "a.b.DO", "args": {}, "outcome": "link_down"});
        assert_eq!(csv_line(&record("fprime.command", 18, false, refused)), None);
        assert_eq!(csv_line(&record("gk.status", 0, false, json!({"name": "x"}))), None);
    }
}
