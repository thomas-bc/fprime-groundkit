//! `fprime-gk dp decode` and `fprime-gk dp validate`: the command line of `fprime-dp`, with the
//! same output, messages and exit codes.

use crate::decode::{decode, DecodeOptions, DpError, DEFAULT_MAX_BYTES, DEFAULT_MAX_RECORDS};
use crate::types::DpDictionary;
use crate::validate::{validate, HeaderSize, Invalid, MIN_PRODUCT};
use crate::{io_error, OPTION_MAX_BYTES, OPTION_MAX_RECORDS, PLUGIN};
use groundkit_core::clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::{CliEnv, Result, Subcommand};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub struct DpCommand;

impl Subcommand for DpCommand {
    fn command(&self) -> Command {
        let value = |name: &'static str, short, help: &'static str| Arg::new(name).short(short).long(name).help(help);
        let flag = |name, short, help| value(name, short, help).action(ArgAction::SetTrue);
        let decode = Command::new("decode")
            .about("Decode a data product binary into a human-readable format")
            .args_override_self(true)
            .arg(value("bin-file", 'b', "Path to input data product binary file (.fdp)"))
            .arg(value(
                "bin-dir",
                'B',
                "Directory of data product binary files; every *.fdp file in it is decoded to <binFilename>.json",
            ))
            .group(groundkit_core::clap::ArgGroup::new("input").args(["bin-file", "bin-dir"]).required(true))
            .arg(value(
                "dictionary",
                'd',
                "Path to F Prime JSON Dictionary [default: the one of the configuration file]",
            ))
            .arg(
                value(
                    "output",
                    'o',
                    "Path to output JSON file (defaults to <binFilename>.json), not the input file. Not allowed with --bin-dir",
                )
                .conflicts_with("bin-dir"),
            )
            .arg(flag(
                "rename-id",
                'r',
                "Name output files <containerName>_<sec>_<usec>.json instead of Dp_<containerId>_<sec>_<usec>.json",
            ))
            .arg(flag("disable-decompression", 'z', "Disable automatic decompression of data products"));
        let validate = Command::new("validate")
            .about("Validate a data product")
            .args_override_self(true)
            .arg(value("bin-file", 'b', "Path to input data product binary file (.fdp)").required(true))
            .arg(value(
                "dictionary",
                'd',
                "Path to F Prime JSON Dictionary [default: the one of the configuration file]",
            ))
            .arg(
                value("header-size", 's', "Use the provided value as the header size for the data product")
                    .value_parser(groundkit_core::clap::value_parser!(i64))
                    .allow_negative_numbers(true),
            )
            .arg(flag("guess-size", 'g', "Guess at the header size"))
            .arg(flag("verbose", 'v', "Verbose output"))
            // The limits are of `decode`: left out of this help, and refused by name in `run`.
            .args(
                ["data-products-max-bytes", "data-products-max-records"]
                    .map(|name| Arg::new(name).long(name).hide(true)),
            );
        Command::new("dp")
            .about("Decode and validate data product files, without a running GDS")
            .subcommand_required(true)
            .arg_required_else_help(true)
            .subcommand(decode)
            .subcommand(validate)
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary", "data-products-max-bytes", "data-products-max-records"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let max_bytes = env.config.plugin(PLUGIN).parse_optional(OPTION_MAX_BYTES)?;
        let configured = env.config.dictionary.to_str().filter(|path| !path.is_empty());
        let max_records = env.config.plugin(PLUGIN).parse_optional(OPTION_MAX_RECORDS)?;
        let outcome = match args.subcommand() {
            Some(("decode", args)) => {
                let Some(dictionary) = text(args, "dictionary").or(configured) else {
                    groundkit_core::err!("fprime-gk: error: `fprime-gk dp decode` needs a dictionary: give --dictionary, or set `dictionary` in fprime-gk.toml");
                    return Ok(ExitCode::from(2));
                };
                let limits = DecodeOptions {
                    decompress: !args.get_flag("disable-decompression"),
                    max_bytes: max_bytes.unwrap_or(DEFAULT_MAX_BYTES),
                    max_records: max_records.unwrap_or(DEFAULT_MAX_RECORDS),
                };
                run_decode(args, dictionary, limits)
            }
            Some(("validate", args)) => {
                for option in ["data-products-max-bytes", "data-products-max-records"] {
                    if args.value_source(option) == Some(groundkit_core::clap::parser::ValueSource::CommandLine) {
                        groundkit_core::err!("fprime-gk: error: --{option} is an option of `fprime-gk dp decode`; `fprime-gk dp validate` cannot honour it");
                        return Ok(ExitCode::from(2));
                    }
                }
                run_validate(args, configured)
            }
            _ => unreachable!("clap requires a subcommand"),
        };
        Ok(match outcome {
            Ok(code) => code,
            Err(Stop::Failure(message)) => {
                groundkit_core::err!("{message}");
                ExitCode::FAILURE
            }
        })
    }
}

enum Stop {
    /// Exit code 1 after this text on the error output.
    Failure(String),
}

fn text<'a>(args: &'a ArgMatches, name: &str) -> Option<&'a str> {
    args.get_one::<String>(name).map(String::as_str)
}

/// The absolute path of an output file, to detect two products written to one file.
fn resolved(path: &str) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
    match (path.parent().and_then(|parent| parent.canonicalize().ok()), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path,
    }
}

/// The start and end of the first `Dp_<digits>_` in `stem`, and the digits.
fn container_id_in(stem: &str) -> Option<(usize, usize, &str)> {
    stem.match_indices("Dp_").find_map(|(start, _)| {
        let digits_start = start + 3;
        let digits = stem[digits_start..].bytes().take_while(u8::is_ascii_digit).count();
        let end = digits_start + digits;
        (digits > 0 && stem[end..].starts_with('_')).then(|| (start, end + 1, &stem[digits_start..end]))
    })
}

/// The output path of `--rename-id`: `Dp_<container id>` replaced by the container's short name.
fn renamed_output(dict: &DpDictionary, bin_file: &str) -> Option<String> {
    let path = Path::new(bin_file);
    let name = path.file_name()?.to_str()?;
    let stem = path.file_stem()?.to_str()?;
    let Some((start, end, digits)) = container_id_in(stem) else {
        groundkit_core::err!("Warning: {name} does not match Dp_<id>_<sec>_<usec> naming, keeping file name");
        return None;
    };
    let id = digits.trim_start_matches('0');
    let number: Option<u64> = if id.is_empty() { Some(0) } else { id.parse().ok() };
    let Some(container) = number.and_then(|id| dict.containers.get(&id)) else {
        groundkit_core::err!(
            "Warning: container id {} ({name}) not found in dictionary, keeping file name",
            if id.is_empty() { "0" } else { id }
        );
        return None;
    };
    let short_name = container.name.rsplit('.').next().unwrap_or(&container.name);
    let renamed = format!("{}{short_name}_{}.json", &stem[..start], &stem[end..]);
    Some(path.with_file_name(renamed).to_string_lossy().into_owned())
}

fn default_output(bin_file: &str) -> String {
    Path::new(bin_file).with_extension("json").to_string_lossy().into_owned()
}

/// Decode one file and write its JSON. `Ok(false)` is a product that does not decode.
fn decode_file(
    dict: &DpDictionary,
    bin_file: &str,
    output: &str,
    options: DecodeOptions,
) -> std::result::Result<bool, String> {
    groundkit_core::out!("Decoding {bin_file}...");
    let run = || {
        let size = std::fs::metadata(bin_file).map_err(|e| DpError::Unexpected(io_error(&e, bin_file)))?.len();
        if size > options.max_bytes {
            return Err(crate::decode::over_limit(options.max_bytes));
        }
        let data = std::fs::read(bin_file).map_err(|e| DpError::Unexpected(io_error(&e, bin_file)))?;
        let decoded = decode(dict, &data, options)?;
        std::fs::write(output, groundkit_core::serde_json::to_string_pretty(&decoded.to_json()).unwrap_or_default())
            .map_err(|e| DpError::Unexpected(io_error(&e, output)))
    };
    match run() {
        Ok(()) => {
            groundkit_core::out!("Decoding complete: {output}");
            Ok(true)
        }
        Err(DpError::Product(message)) => {
            groundkit_core::err!("Error: {message}");
            Ok(false)
        }
        Err(DpError::Unexpected(message)) => {
            groundkit_core::err!("Unexpected error: {message}");
            Err(message)
        }
    }
}

fn run_decode(args: &ArgMatches, dictionary: &str, options: DecodeOptions) -> std::result::Result<ExitCode, Stop> {
    let (bin_file, bin_dir) = (text(args, "bin-file"), text(args, "bin-dir"));
    let dict = DpDictionary::load(dictionary).map_err(|e| Stop::Failure(format!("error: {e}")))?;
    let output = text(args, "output");
    let bin_files = match (bin_file, bin_dir) {
        (Some(file), _) => vec![file.to_string()],
        (None, Some(dir)) => {
            let entries =
                std::fs::read_dir(dir).map_err(|_| Stop::Failure(format!("error: {dir} is not a directory")))?;
            let mut names: Vec<String> = entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.ends_with(".fdp"))
                .collect();
            names.sort();
            if names.is_empty() {
                return Err(Stop::Failure(format!("No .fdp files found in {dir}")));
            }
            names.iter().map(|name| Path::new(dir).join(name).to_string_lossy().into_owned()).collect()
        }
        (None, None) => unreachable!("clap requires one of the two"),
    };
    let mut failures = 0;
    let mut written: HashMap<PathBuf, &str> = HashMap::new();
    for bin_file in &bin_files {
        let renamed =
            if output.is_none() && args.get_flag("rename-id") { renamed_output(&dict, bin_file) } else { None };
        let output = output.map(str::to_string).or(renamed).unwrap_or_else(|| default_output(bin_file));
        let resolved = resolved(&output);
        if let Some(earlier) = written.get(&resolved) {
            groundkit_core::err!(
                "Error: skipping {bin_file}: output {} already written from {earlier}",
                resolved.display()
            );
            failures += 1;
            continue;
        }
        if groundkit_core::offline::same_file(Path::new(&output), Path::new(bin_file)) {
            groundkit_core::err!(
                "Error: {bin_file} is not decoded: the output {output} is the same file; name another with --output"
            );
            failures += 1;
            continue;
        }
        match decode_file(&dict, bin_file, &output, options) {
            Ok(true) => drop(written.insert(resolved, bin_file)),
            Ok(false) => failures += 1,
            Err(message) => {
                groundkit_core::err!("Error: failed to decode {bin_file}: {message}");
                failures += 1;
            }
        }
    }
    if bin_dir.is_some() {
        groundkit_core::out!("Decoded {}/{} data products", bin_files.len() - failures, bin_files.len());
    }
    Ok(if failures > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// `configured` is the dictionary of the configuration file: read when the command line names none and
/// neither gives the size of the header nor asks to guess it.
fn run_validate(args: &ArgMatches, configured: Option<&str>) -> std::result::Result<ExitCode, Stop> {
    let header_size = args.get_one::<i64>("header-size").copied().unwrap_or(0);
    let bin_file = text(args, "bin-file").expect("required");
    let configured = configured.filter(|_| header_size <= 0 && !args.get_flag("guess-size"));
    let dict = match text(args, "dictionary").or(configured) {
        Some(path) => Some(DpDictionary::load(path).map_err(|e| Stop::Failure(format!("error: {e}")))?),
        None => None,
    };
    // The file and the reason are two lines: `err!` writes one line a call.
    let crash = |reason: String| {
        groundkit_core::err!("Unable to validate Data Product file {bin_file}");
        Stop::Failure(reason)
    };
    let data = std::fs::read(bin_file).map_err(|e| crash(io_error(&e, bin_file)))?;
    let header_size = match (header_size, &dict) {
        (size, _) if size > 0 => HeaderSize::Given(size as usize),
        // A file too small for any header is reported as such before the dictionary is used.
        (_, Some(dict)) if data.len() >= MIN_PRODUCT => HeaderSize::Dictionary(dict.header_size().map_err(crash)?),
        _ => HeaderSize::Guess,
    };
    let validation = validate(&data, header_size);
    if args.get_flag("verbose") {
        validation.verbose.iter().for_each(|line| groundkit_core::out!("{line}"));
    }
    match validation.result {
        Ok(()) => {
            groundkit_core::out!("Validation OK!");
            Ok(ExitCode::SUCCESS)
        }
        Err(Invalid::Failed(message)) => Err(Stop::Failure(message)),
        Err(Invalid::Crash(reason)) => Err(crash(reason)),
    }
}
