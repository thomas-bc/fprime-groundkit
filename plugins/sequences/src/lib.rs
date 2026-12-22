//! Compiler for classic `Svc::CmdSequencer` sequence files: the function of `fprime-seqgen`
//! (SEQ-1, CLI-5), as a library and as the `fprime-gk seqgen` subcommand.
//!
//! The result is the binary `fprime-seqgen` writes for a valid file (`fixtures/sequences`), and an
//! error naming the file and line for every file that is refused.

pub mod parser;
pub mod time;

pub use groundkit_core::offline::{
    dictionary_path, json_line, load_dictionary, read_dictionary_json, read_file, MAX_INPUT,
};

use groundkit_core::axum::extract::State;
use groundkit_core::axum::http::StatusCode;
use groundkit_core::axum::routing::post;
use groundkit_core::axum::{Json, Router};
use groundkit_core::clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::dictionary::Type;
use groundkit_core::serde_json::json;
use groundkit_core::serde_json::Value;
use groundkit_core::{
    ApiError, CliEnv, Context, Dictionary, Manifest, PacketType, Plugin, Registry, Result, Routes, Subcommand, UiBundle,
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

/// Time base written when none is given: any (`TB_DONT_CARE`), at the value the dictionary gives it.
pub const TIMEBASE_ANY: u32 = 0xFFFF;

/// The value `TIMEBASE_ANY` has in the file: `TB_DONT_CARE` of the enumeration `TimeBase` of the
/// dictionary, which `Svc::CmdSequencer` compares the field with; 0xFFFF when the dictionary has none.
fn any_time_base(dict: &Dictionary) -> u64 {
    let Some(Type::Enum { constants, .. }) = dict.types.get("TimeBase") else {
        return u64::from(TIMEBASE_ANY);
    };
    let any =
        constants.iter().find(|(name, _)| name == "TB_DONT_CARE").and_then(|(_, value)| u64::try_from(*value).ok());
    any.unwrap_or(u64::from(TIMEBASE_ANY))
}

fn put(dict: &Dictionary, name: &str, default: Type, value: u64, out: &mut Vec<u8>) -> std::result::Result<(), String> {
    let ty = match dict.config_type(name, default.clone()) {
        Type::Enum { rep, .. } => *rep,
        ty @ Type::Int { .. } => ty,
        _ => default,
    };
    dict.encode(&ty, &json!(value), out).map_err(|e| format!("{name}: {}", e.0))
}

/// One record of the binary file: descriptor, time, length and the command packet.
fn record(
    dict: &Dictionary,
    statement: &parser::Statement,
    time: time::Time,
    out: &mut Vec<u8>,
) -> std::result::Result<(), String> {
    let Some(command) = dict.command(&statement.mnemonic) else {
        return Err(format!("'{}' does not match any command in the command dictionary.", statement.mnemonic));
    };
    let mut packet = Vec::new();
    let packet_type = PacketType::COMMAND.in_dictionary(dict).0;
    put(dict, "FwPacketDescriptorType", Type::U16, u64::from(packet_type), &mut packet)?;
    put(dict, "FwOpcodeType", Type::U32, u64::from(command.opcode), &mut packet)?;
    // The Python tool ignores arguments beyond the command's and writes a packet without the missing ones;
    // here the count is checked as for a command that is sent (`Dictionary::encode_command`).
    if statement.args.len() != command.params.len() {
        let (takes, given) = (command.params.len(), statement.args.len());
        return Err(format!("{} takes {takes} arguments, {given} given", statement.mnemonic));
    }
    let mut errors = Vec::new();
    let written = statement.wide.iter().zip(&statement.beyond_double);
    for ((param, value), (wide, beyond_double)) in command.params.iter().zip(&statement.args).zip(written) {
        // An array or object goes on as JSON text: read against the type of an array or struct
        // argument, the text itself for any other.
        // What a type of text takes and is not what was written: the text of a number no double holds,
        // or a JSON text that holds an integer beyond 64 bits rounded to a double. The members of an
        // array or struct argument are numbers, which their types take or refuse.
        let (value, text) = match (value, &param.ty) {
            (Value::Array(_) | Value::Object(_), Type::Array { .. } | Type::Struct { .. }) => {
                (json!(value.to_string()), None)
            }
            (Value::Array(_) | Value::Object(_), _) => (json!(json_line(value)), wide.as_ref()),
            _ => (value.clone(), None),
        };
        errors.push(match (dict.encode(&param.ty, &value, &mut packet), beyond_double) {
            (Ok(()), Some(number)) => format!("{}: {} is beyond a double", param.name, short(number)),
            (Ok(()), None) => match text {
                Some(integer) => {
                    format!("{}: {} is beyond 64 bits and cannot be kept in the text", param.name, short(integer))
                }
                None => String::new(),
            },
            (Err(e), _) => format!("{}: {}", param.name, e.0),
        });
    }
    if errors.iter().any(|e| !e.is_empty()) {
        return Err(format!("{} errored: {}", statement.mnemonic, errors.join(",")));
    }
    let length = u32::try_from(packet.len()).map_err(|_| format!("{}: command too long", statement.mnemonic))?;
    out.push(u8::from(statement.relative));
    out.extend_from_slice(&time.seconds.to_be_bytes());
    out.extend_from_slice(&time.useconds.to_be_bytes());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&packet);
    Ok(())
}

/// One error of a sequence text.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    /// From 1.
    pub line: usize,
    /// From 1: where the text stops being a sequence, or the first character of the statement.
    pub column: usize,
    pub message: String,
    stage: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Syntax,
    /// The time tag or the text of an argument.
    Statement,
    /// The command against the dictionary.
    Command,
    /// The file as a whole.
    File,
}

/// Compile the text of a sequence to the binary `Svc::CmdSequencer` loads, or say what is wrong with it:
/// the first error, or with `all_errors` every error.
pub fn check(text: &str, dict: &Dictionary, timebase: u32, all_errors: bool) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let statements = parser::parse(text).map_err(|e| {
        let found = match e.found {
            Some('\n') => "unexpected end of line".to_string(),
            Some(c) => format!("unexpected {c:?}"),
            None => "unexpected end of file".to_string(),
        };
        let message = format!("syntax error: {found}");
        vec![Diagnostic { line: e.line, column: e.column, message, stage: Stage::Syntax }]
    })?;

    let mut records = Vec::new();
    let mut count: u32 = 0;
    let mut errors = Vec::new();
    for statement in &statements {
        let time = match &statement.arg_error {
            Some(e) => Err(e.clone()),
            None => time::parse(&statement.time, !statement.relative),
        };
        let built = match time {
            Ok(time) => record(dict, statement, time, &mut records).map_err(|e| (Stage::Command, e)),
            Err(e) => Err((Stage::Statement, e)),
        };
        match built {
            Ok(()) => count = count.saturating_add(1),
            Err((stage, message)) => {
                errors.push(Diagnostic { line: statement.line, column: statement.column, message, stage });
                if !all_errors {
                    break;
                }
            }
        }
    }
    let whole = |message: String| vec![Diagnostic { line: 1, column: 1, message, stage: Stage::File }];
    if !errors.is_empty() {
        return Err(errors);
    }

    let size = u32::try_from(records.len() + 4).map_err(|_| whole("the sequence is larger than 4 GiB".into()))?;
    let mut out = Vec::with_capacity(records.len() + 15);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    let written = if timebase == TIMEBASE_ANY { any_time_base(dict) } else { u64::from(timebase) };
    put(dict, "FwTimeBaseStoreType", Type::U16, written, &mut out)
        .map_err(|_| whole(format!("time base {timebase:#x} does not fit the time base field")))?;
    put(dict, "FwTimeContextStoreType", Type::U8, 0xFF, &mut out).map_err(whole)?;
    out.extend_from_slice(&records);
    let crc = groundkit_core::crc32(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(out)
}

/// `check`, with the errors as the lines `fprime-gk seqgen` prints.
///
/// `file` is the name of the sequence in the messages. With `continue_on_error` every error of the
/// file is reported, one per line, instead of the first.
pub fn compile(
    text: &str,
    file: &str,
    dict: &Dictionary,
    timebase: u32,
    continue_on_error: bool,
) -> std::result::Result<Vec<u8>, String> {
    check(text, dict, timebase, continue_on_error).map_err(|errors| {
        let lines = |stage| {
            let of_stage = errors.iter().filter(move |e| e.stage == stage);
            of_stage.map(|e| format!("{file}:{}: {}", e.line, e.message)).collect::<Vec<_>>()
        };
        match errors[0].stage {
            Stage::Syntax => return format!("{file}:{}:{}: {}", errors[0].line, errors[0].column, errors[0].message),
            Stage::File => return format!("{file}: {}", errors[0].message),
            Stage::Statement | Stage::Command => {}
        }
        let (statements, mut commands) = (lines(Stage::Statement), lines(Stage::Command));
        match (statements.is_empty(), continue_on_error) {
            (true, _) => {}
            (false, true) => commands.insert(0, format!("Parsing error: {}", statements.join("\n"))),
            (false, false) => {
                let e = &errors[0];
                let (line, message) = (e.line, &e.message);
                return format!("Parsing error: {file}:{line}: Encountered syntax error parsing timestamp: {message}");
            }
        }
        commands.join("\n")
    })
}

/// Compile the sequence file `input` with the dictionary file `dictionary`.
pub fn compile_file(
    input: &Path,
    dictionary: &Path,
    timebase: u32,
    continue_on_error: bool,
) -> std::result::Result<Vec<u8>, String> {
    let bytes = read_file(input)?;
    let dict = load_dictionary(dictionary)?;
    let file = std::path::absolute(input).unwrap_or_else(|_| input.to_path_buf()).display().to_string();
    let text = String::from_utf8(bytes).map_err(|e| {
        let line = e.as_bytes()[..e.utf8_error().valid_up_to()].iter().filter(|b| **b == b'\n').count() + 1;
        format!("Parsing error: {file}:{line}: the file is not UTF-8 text")
    })?;
    compile(&text, &file, &dict, timebase, continue_on_error)
}

pub struct SequencesPlugin;

impl Plugin for SequencesPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "sequences",
            version: env!("CARGO_PKG_VERSION"),
            // The tab uploads the compiled sequence and sends the command that runs it.
            requires_routes: vec!["files", "commands"],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_subcommand(Arc::new(SeqgenCommand))?;
        reg.add_tab(UiBundle {
            tab_id: "sequences",
            title: Some("Sequences"),
            order: 90,
            module: "sequences.js",
            files: UI_FILES,
        })?;
        reg.add_routes(Routes {
            prefix: "sequences",
            router: Router::new().route("/compile", post(compile_route)).route("/check", post(check_route)),
            // Building a binary changes nothing in the GDS.,
        })
    }
}

/// The tab module, embedded in the binary.
const UI_FILES: &[(&str, &[u8])] = &[
    ("sequences.js", include_bytes!("../ui/sequences.js")),
    ("sequences.css", include_bytes!("../ui/sequences.css")),
    // CodeMirror 5.65.21 (MIT), vendored with its completion and lint addons.
    ("codemirror/codemirror.js", include_bytes!("../ui/codemirror/codemirror.js")),
    ("codemirror/codemirror.css", include_bytes!("../ui/codemirror/codemirror.css")),
    ("codemirror/show-hint.js", include_bytes!("../ui/codemirror/show-hint.js")),
    ("codemirror/show-hint.css", include_bytes!("../ui/codemirror/show-hint.css")),
    ("codemirror/lint.js", include_bytes!("../ui/codemirror/lint.js")),
];

/// A number as a message names it: its first characters when it is long.
fn short(number: &str) -> String {
    match number.char_indices().nth(40) {
        Some((cut, _)) => format!("{}... ({} characters)", &number[..cut], number.chars().count()),
        None => number.to_string(),
    }
}

/// A compile takes the time of its text (up to the largest body the API takes), so it runs on a thread
/// that may block: the threads of the runtime stay with the link, the storage and the other requests.
async fn off_runtime<T: Send + 'static>(compile: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    let failed = |e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", format!("the compiler failed: {e}"));
    tokio::task::spawn_blocking(compile).await.map_err(failed)
}

/// `{"name", "text"}` gives the binary of `fprime-gk seqgen` for that text, as hexadecimal, with what the
/// tool prints (`output`); a sequence with an error is answered 422 with the message of the tool.
/// `name` is the path the messages name.
async fn compile_route(State(ctx): State<Context>, Json(request): Json<Value>) -> Result<Json<Value>, ApiError> {
    groundkit_core::only_members(&request, &["name", "text"])?;
    let text = request["text"].as_str().ok_or_else(|| ApiError::bad_request("text: a string is required"))?.to_string();
    let name = request["name"].as_str().unwrap_or("sequence.seq").to_string();
    let binary = off_runtime(move || compile(&text, &name, &ctx.dictionary, TIMEBASE_ANY, true))
        .await?
        .map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid", e))?;
    let hex: String = binary.iter().map(|b| format!("{b:02x}")).collect();
    Ok(Json(json!({"hex": hex, "size": binary.len(), "output": summary(&binary, TIMEBASE_ANY)})))
}

/// `{"text"}` gives every error of that sequence text, for an editor: `{"diagnostics": [{"line", "column",
/// "message"}]}`, lines and columns from 1; empty for a sequence that builds.
async fn check_route(State(ctx): State<Context>, Json(request): Json<Value>) -> Result<Json<Value>, ApiError> {
    groundkit_core::only_members(&request, &["text"])?;
    let text = request["text"].as_str().ok_or_else(|| ApiError::bad_request("text: a string is required"))?.to_string();
    let errors =
        off_runtime(move || check(&text, &ctx.dictionary, TIMEBASE_ANY, true)).await?.err().unwrap_or_default();
    let diagnostics: Vec<Value> =
        errors.iter().map(|e| json!({"line": e.line, "column": e.column, "message": e.message})).collect();
    Ok(Json(json!({"diagnostics": diagnostics})))
}

/// What `fprime-seqgen` prints for a sequence it built: the size of its records, which is the size the
/// file starts with less the checksum, and the checksum, which ends the file.
fn summary(binary: &[u8], timebase: u32) -> String {
    let shown = if timebase == TIMEBASE_ANY { "ANY".to_string() } else { format!("{timebase:#x}") };
    let field = |at: &[u8]| at.try_into().map_or(0, u32::from_be_bytes);
    let records = field(binary.get(..4).unwrap_or_default()).saturating_sub(4);
    let crc = field(binary.get(binary.len().saturating_sub(4)..).unwrap_or_default());
    format!("Sequence is {records} bytes with timebase {shown}\nCRC: {crc} (0x{crc:04X})\n")
}

struct SeqgenCommand;

impl Subcommand for SeqgenCommand {
    fn command(&self) -> Command {
        Command::new("seqgen")
            .about("Build the binary file of a command sequence")
            .after_help(
                "A sequence that is refused is said on the standard output, as by fprime-seqgen; the exit code is 1.",
            )
            .arg(Arg::new("sequence").required(true).help("Path of the sequence text file"))
            .arg(Arg::new("output").help("Path of the binary file [default: the sequence path with .bin]"))
            .arg(
                Arg::new("timebase")
                    .short('t')
                    .long("timebase")
                    .help("Time base of the sequence, a number such as 2 or 0x2 [default: 0xFFFF, any time base]"),
            )
            .arg(
                Arg::new("all-errors")
                    .long("all-errors")
                    .action(ArgAction::SetTrue)
                    .help("Report every error of the sequence, not only the first"),
            )
    }

    /// Messages go to the standard output.
    fn honours(&self) -> &'static [&'static str] {
        &["dictionary"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let input = PathBuf::from(args.get_one::<String>("sequence").expect("required"));
        let timebase = match args.get_one::<String>("timebase") {
            None => TIMEBASE_ANY,
            Some(text) => match groundkit_core::dictionary::input::integer(text).and_then(|i| u32::try_from(i).ok()) {
                Some(timebase) => timebase,
                None => {
                    groundkit_core::out!("Could not parse time base {text}");
                    return Ok(ExitCode::FAILURE);
                }
            },
        };
        let output = match args.get_one::<String>("output") {
            Some(output) => PathBuf::from(output),
            None => input.with_extension("bin"),
        };
        if groundkit_core::offline::same_file(&output, &input) {
            groundkit_core::out!(
                "{} is not compiled: the output {} is the same file; name another output",
                input.display(),
                output.display()
            );
            return Ok(ExitCode::FAILURE);
        }
        let dictionary = dictionary_path(env)?;
        let result = compile_file(&input, &dictionary, timebase, args.get_flag("all-errors"));
        let binary = match result {
            Ok(binary) => binary,
            Err(message) => {
                // One line per error: each begins with the path of the file. A line end elsewhere is of the
                // file name or of the sequence, and is written out.
                let file = std::path::absolute(&input).unwrap_or_else(|_| input.clone()).display().to_string();
                for (number, error) in message.split(&format!("\n{file}:")).enumerate() {
                    match number {
                        0 => groundkit_core::out!("{error}"),
                        _ => groundkit_core::out!("{file}:{error}"),
                    }
                }
                return Ok(ExitCode::FAILURE);
            }
        };
        if let Err(e) = std::fs::write(&output, &binary) {
            groundkit_core::out!("Encountered problem opening output file '{}': {e}", output.display());
            return Ok(ExitCode::FAILURE);
        }
        groundkit_core::print_line(summary(&binary, timebase).trim_end_matches('\n'));
        Ok(ExitCode::SUCCESS)
    }
}
