//! Parameter database files (PRM-1, CLI-5): JSON to the `.dat` file `Svc::PrmDb` loads or to a
//! command sequence, and a `.dat` file back to JSON, text or CSV. The functions of
//! `fprime-prm-write` and `fprime-prm-decode`, as a library and as `fprime-gk` subcommands.

mod decode;

use groundkit_core::clap::{Arg, ArgAction, ArgMatches, Command};
use groundkit_core::dictionary::Type;
use groundkit_core::serde_json::Value;
use groundkit_core::serde_json::{self, json};
use groundkit_core::{CliEnv, Dictionary, Manifest, Plugin, Registry, Result, Subcommand};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const DELIMITER: u8 = 0xA5;

/// A parameter of the dictionary.
#[derive(Debug, Clone)]
pub struct Param {
    pub component: String,
    pub name: String,
    pub id: u64,
    pub ty: Type,
    pub default: Option<serde_json::Value>,
}

impl Param {
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.component, self.name)
    }
}

#[cfg(test)]
thread_local! {
    /// How many parameters of the dictionary were read to find those of a file.
    static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn read() {
    #[cfg(test)]
    READ.set(READ.get() + 1);
}

/// The parameters of a dictionary, by qualified name, and what is needed to serialize their values.
pub struct ParamDictionary {
    pub params: Vec<Param>,
    types: Dictionary,
    /// Size in bytes of the parameter identifier in a record: that of `FwPrmIdType`, as `Svc::PrmDb` reads it.
    id_size: usize,
    /// What a `.dat` file starts with, by the F Prime version of the dictionary.
    checksum: Checksum,
}

/// The checksum of the records at the start of a `.dat` file, as the `Svc::PrmDb` of an F Prime version
/// writes and reads it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Checksum {
    /// Before v4.2: the file starts at the first record.
    None,
    /// v4.2 (from the development commit `v4.1.1-47` to `v4.2.0-6`, and the releases v4.2.x): in the byte order of the processor of the flight software. Written little-endian, read in
    /// either order.
    Native,
    /// From v4.3: big-endian.
    BigEndian,
}

impl Checksum {
    /// By the `frameworkVersion` of the dictionary: a release (`v3.6.0`, `4.2.1`, `v4.2.0a1`) or what
    /// `git describe` gives between two (`v4.2.0-719-g921de8e2bc`: 719 commits after v4.2.0). The checksum came
    /// with the commit `v4.1.1-47` and is big-endian from `v4.2.0-7`; the releases v4.2.x after v4.2.0 do
    /// not have that second commit. Big-endian when it is not a version number.
    fn of(json: &serde_json::Value) -> Checksum {
        let version = json["metadata"]["frameworkVersion"].as_str().unwrap_or("");
        let mut parts = version.trim_start_matches('v').splitn(3, '.');
        let mut number = || parts.next().and_then(|part| part.parse::<u32>().ok());
        let (Some(major), Some(minor)) = (number(), number()) else {
            return Checksum::BigEndian;
        };
        // The third number and, of a described version, the count of commits after its release.
        let mut rest = parts.next().unwrap_or("").split('-');
        let patch = rest.next().unwrap_or("");
        let commits = match (rest.next(), rest.next()) {
            (Some(count), Some(hash)) if hash.starts_with('g') => count.parse::<u32>().unwrap_or(0),
            _ => 0,
        };
        match (major, minor, patch) {
            (4, 1, "1") if commits >= 47 => Checksum::Native,
            (4, 2, "0") if commits >= 7 => Checksum::BigEndian,
            (4, 2, _) => Checksum::Native,
            _ if (major, minor) < (4, 2) => Checksum::None,
            _ => Checksum::BigEndian,
        }
    }

    fn size(self) -> usize {
        if self == Checksum::None {
            0
        } else {
            4
        }
    }
}

impl ParamDictionary {
    pub fn load(path: &Path) -> std::result::Result<Self, String> {
        Self::from_json(&path.display().to_string(), groundkit_core::offline::read_dictionary_json(path)?)
    }

    pub fn from_json(file: &str, mut json: serde_json::Value) -> std::result::Result<Self, String> {
        let list = json["parameters"].as_array().cloned().unwrap_or_default();
        let checksum = Checksum::of(&json);
        // The dictionary loader resolves the types of commands: hand it each parameter as one.
        let commands: Vec<serde_json::Value> = list
            .iter()
            .enumerate()
            .map(|(i, p)| json!({"name": i.to_string(), "opcode": i, "formalParams": [{"name": "value", "type": p["type"]}]}))
            .collect();
        // A file that is no object is left as it is, for the loader to refuse.
        if let Some(top) = json.as_object_mut() {
            top.insert("commands".into(), commands.into());
            for section in ["events", "telemetryChannels", "telemetryPacketSets"] {
                top.insert(section.into(), json!([]));
            }
        }
        let types = Dictionary::parse(file, &json.to_string())
            .map_err(|e| e.to_string().replace("commands[", "parameters["))?;
        let id_bits = match types.config_type("FwPrmIdType", Type::U32) {
            Type::Int { bits, .. } => bits,
            other => return Err(format!("{file}: FwPrmIdType is {}, not an integer", other.name())),
        };
        let mut params = Vec::with_capacity(list.len());
        for (i, (item, command)) in list.iter().zip(&types.commands).enumerate() {
            let at = |problem: &str| format!("{file}: parameters[{i}]: {problem}");
            let full = item["name"].as_str().ok_or_else(|| at("missing string field \"name\""))?;
            let (component, name) = full
                .rsplit_once('.')
                .filter(|(c, n)| !c.is_empty() && !n.is_empty())
                .ok_or_else(|| at("the name is not component.parameter"))?;
            let id = item["id"].as_u64().ok_or_else(|| at("missing unsigned integer field \"id\""))?;
            if id_bits < 64 && id >> id_bits != 0 {
                return Err(at(&format!("\"id\" {id} does not fit FwPrmIdType ({id_bits} bits)")));
            }
            params.push(Param {
                component: component.to_string(),
                name: name.to_string(),
                id,
                ty: command.params[0].ty.clone(),
                default: item.get("default").filter(|d| !d.is_null()).map(|d| plain_default(&command.params[0].ty, d)),
            });
        }
        // The order of a `.dat` file: by qualified name.
        params.sort_by_key(Param::full_name);
        Ok(ParamDictionary { params, types, id_size: usize::from(id_bits / 8), checksum })
    }

    /// The parameters to write and their values: those of the JSON file, by qualified
    /// name, and with `defaults` also those that have a default in the dictionary.
    pub fn select<'a>(
        &'a self,
        file: &serde_json::Value,
        defaults: bool,
    ) -> std::result::Result<Vec<(&'a Param, serde_json::Value)>, String> {
        let components = file.as_object().ok_or("the parameter file is not a JSON object of components")?;
        let known: HashSet<(&str, &str)> =
            self.params.iter().inspect(|_| read()).map(|p| (p.component.as_str(), p.name.as_str())).collect();
        for (component, values) in components {
            let values = values.as_object().ok_or_else(|| format!("{component} is not a JSON object of parameters"))?;
            for name in values.keys() {
                if !known.contains(&(component.as_str(), name.as_str())) {
                    return Err(format!("Unable to find param {component}.{name} in dictionary"));
                }
            }
        }
        let mut selected = Vec::new();
        for param in &self.params {
            let given = components.get(&param.component).and_then(|c| c.get(&param.name));
            let value = given.or(param.default.as_ref().filter(|_| defaults));
            if let Some(value) = value.filter(|v| !v.is_null()) {
                selected.push((param, value.clone()));
            }
        }
        Ok(selected)
    }

    /// The bytes of a `.dat` file with these values, after the checksum that the F Prime of the dictionary reads.
    pub fn to_dat(&self, values: &[(&Param, serde_json::Value)]) -> std::result::Result<Vec<u8>, String> {
        let mut data = Vec::new();
        for (param, value) in values {
            let mut bytes = Vec::new();
            self.types
                .encode(&param.ty, value, &mut bytes)
                .map_err(|e| format!("{} [{}]: {}", param.full_name(), param.ty.name(), e.0))?;
            let size =
                u32::try_from(self.id_size + bytes.len()).map_err(|_| format!("{}: too long", param.full_name()))?;
            data.push(DELIMITER);
            data.extend_from_slice(&size.to_be_bytes());
            data.extend_from_slice(&param.id.to_be_bytes()[8 - self.id_size..]);
            data.extend_from_slice(&bytes);
        }
        let sum = checksum(&data);
        let mut out = match self.checksum {
            Checksum::None => Vec::new(),
            Checksum::Native => sum.to_le_bytes().to_vec(),
            Checksum::BigEndian => sum.to_be_bytes().to_vec(),
        };
        out.extend_from_slice(&data);
        Ok(out)
    }

    /// The values of a `.dat` file, in file order.
    pub fn from_dat<'a>(&'a self, dat: &[u8]) -> std::result::Result<Vec<(&'a Param, Value)>, String> {
        decode::from_dat(self, dat, &mut Vec::new())
    }

    /// The parameters of a `.dat` file that `to_dat` of the values of `from_dat` writes with other bytes:
    /// a value with no exact JSON, as a string that is not UTF-8.
    pub fn not_exact<'a>(&'a self, dat: &[u8]) -> std::result::Result<Vec<&'a Param>, String> {
        let mut changed = Vec::new();
        decode::from_dat(self, dat, &mut changed)?;
        Ok(changed)
    }
}

/// A default as the encoder takes it: the dictionary writes a constant with the name of its enum (`M.Mode.ON`).
fn plain_default(ty: &Type, value: &Value) -> Value {
    let list = |ty: &Type, items: &[Value]| items.iter().map(|v| plain_default(ty, v)).collect();
    match (ty, value) {
        (Type::Enum { name, .. }, Value::String(text)) => {
            text.strip_prefix(name.as_str()).and_then(|rest| rest.strip_prefix('.')).unwrap_or(text).into()
        }
        (Type::Array { element, .. }, Value::Array(items)) => list(element, items),
        (Type::Struct { members, .. }, Value::Object(map)) => map
            .iter()
            .map(|(name, v)| match (members.iter().find(|m| m.name == *name), v) {
                (Some(member), Value::Array(items)) if member.count.is_some() => {
                    (name.clone(), list(&member.ty, items))
                }
                (Some(member), v) => (name.clone(), plain_default(&member.ty, v)),
                (None, v) => (name.clone(), v.clone()),
            })
            .collect(),
        (_, value) => value.clone(),
    }
}

/// The checksum at the start of a `.dat` file, over the bytes after it.
fn checksum(data: &[u8]) -> u32 {
    !groundkit_core::crc32(data)
}

/// A text between the quotes a sequence reads it back from: the language has no escapes, and a `\` before
/// a quote keeps both. None when neither `"` nor `'` can hold it.
fn quoted(text: &str) -> Option<String> {
    let holds = |quote: char| {
        let mut escaped = false;
        for c in text.chars() {
            if matches!(c, '\n' | '\r') || (c == quote && !escaped) {
                return false;
            }
            escaped = c == '\\' && !escaped;
        }
        !escaped
    };
    ['"', '\''].into_iter().find(|quote| holds(*quote)).map(|quote| format!("{quote}{text}{quote}"))
}

/// The text of a command sequence that sets these values; with `save`, also saves each. Every line has a
/// time tag, so `seqgen` takes the file (the Python tool leaves the save lines without one).
pub fn to_seq(values: &[(&Param, serde_json::Value)], save: bool) -> std::result::Result<String, String> {
    let mut lines = vec!["; Autocoded sequence file from JSON".to_string()];
    for (param, value) in values {
        let command = format!("{}.{}", param.component, param.name.to_uppercase());
        let text = match value {
            Value::String(text) => quoted(text).ok_or_else(|| {
                let name = param.full_name();
                format!(
                    "{name}: a sequence cannot hold this text (a line break, a \\ at its end, or both \" and '); \
                     prm-write dat can"
                )
            })?,
            // An array or a structure is a quoted JSON text, which `seqgen` reads against the type of the
            // argument: its own text of one has no quoted keys. A `'` of the JSON is written as its escape.
            Value::Array(_) | Value::Object(_) => {
                format!("'{}'", groundkit_core::offline::json_line(value).replace('\'', "\\u0027"))
            }
            _ => groundkit_core::offline::json_line(value),
        };
        lines.push(format!("R00:00:00 {command}_PRM_SET {text}"));
        if save {
            lines.push(format!("R00:00:00 {command}_PRM_SAVE"));
        }
    }
    Ok(lines.join("\n"))
}

/// Decoded values as the JSON `prm-write` reads: component, parameter, value.
pub fn to_json(values: &[(&Param, Value)]) -> Value {
    let mut components = serde_json::Map::new();
    for (param, value) in values {
        let component = components.entry(param.component.clone()).or_insert_with(|| json!({}));
        component[&param.name] = value.clone();
    }
    Value::Object(components)
}

/// A text as it is, any other value as JSON.
fn shown(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_string)
}

/// Decoded values as text, grouped by component.
pub fn to_text(values: &[(&Param, Value)]) -> String {
    let mut lines = Vec::new();
    let mut current: Option<&str> = None;
    for (param, value) in values {
        if current != Some(&param.component) {
            if current.is_some() {
                lines.push(String::new());
            }
            lines.push(format!("Component: {}", param.component));
            current = Some(&param.component);
        }
        let shown = match value {
            Value::String(text) => format!("\"{text}\""),
            other => other.to_string(),
        };
        lines.push(format!("  {} = {shown} (type: {}, id: {})", param.name, param.ty.name(), param.id));
    }
    lines.join("\n")
}

/// Decoded values as CSV: `Component,Parameter,Value,Type,ID`.
pub fn to_csv(values: &[(&Param, Value)]) -> String {
    let mut lines = vec!["Component,Parameter,Value,Type,ID".to_string()];
    for (param, value) in values {
        let mut shown = shown(value);
        if shown.contains([',', '"', '\n', '\r']) {
            shown = format!("\"{}\"", shown.replace('"', "\"\""));
        }
        lines.push(format!("{},{},{shown},{},{}", param.component, param.name, param.ty.name(), param.id));
    }
    lines.join("\n")
}

pub struct ParamsPlugin;

impl Plugin for ParamsPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "params", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_subcommand(Arc::new(WriteCommand))?;
        reg.add_subcommand(Arc::new(DecodeCommand))
    }
}

fn output_arg() -> Arg {
    Arg::new("output")
        .short('o')
        .long("output")
        .help("Path of the output file [default: the input path with the extension of the format]")
}

/// Print the message of a failed tool and fail.
fn finish(result: std::result::Result<(), String>) -> Result<ExitCode> {
    Ok(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            groundkit_core::err!("{message}");
            ExitCode::FAILURE
        }
    })
}

/// The checks before a tool starts; a refusal goes to the standard error.
fn begin(verb: &str, name: &str, input: &Path, dictionary: &Path, output: &Path, format: &str) -> Option<ExitCode> {
    let refused = if !input.exists() {
        format!("Unable to find {}", input.display())
    } else if input.is_dir() {
        format!("{name} is a dir {}", input.display())
    } else if !dictionary.exists() {
        format!("Unable to find {}", dictionary.display())
    } else if groundkit_core::offline::same_file(output, input) {
        format!(
            "{} is not read: the output {} is the same file; name another with --output",
            input.display(),
            output.display()
        )
    } else {
        groundkit_core::out!("{verb} {} to {} (format: .{format})", input.display(), output.display());
        return None;
    };
    groundkit_core::err!("{refused}");
    Some(ExitCode::FAILURE)
}

/// `Done, writing to` and the resolved path, then the file.
fn write_file(path: &Path, bytes: &[u8]) -> std::result::Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(failed)?;
    let resolved = parent.canonicalize().map_err(failed)?.join(path.file_name().unwrap_or_default());
    groundkit_core::out!("Done, writing to {}", resolved.display());
    std::fs::write(path, bytes).map_err(failed)
}

struct WriteCommand;

impl Subcommand for WriteCommand {
    fn command(&self) -> Command {
        let format = |name: &'static str, about: &'static str| {
            Command::new(name)
                .about(about)
                .arg(Arg::new("json_file").required(true).help("Path of the JSON file of parameter values"))
                .arg(
                    Arg::new("defaults")
                        .long("defaults")
                        .action(ArgAction::SetTrue)
                        .help("Also write the default value of each parameter the file does not give"),
                )
                .arg(output_arg())
        };
        let save = Arg::new("save")
            .long("save")
            .action(ArgAction::SetTrue)
            .help("Follow each parameter set command with its save command");
        Command::new("prm-write")
            .about("Write parameter values from JSON (as fprime-prm-write)")
            .subcommand_required(true)
            .subcommand(format("dat", "Write the parameter database file loaded by PrmDb"))
            .subcommand(format("seq", "Write a command sequence that sets the parameters").arg(save))
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let (format, args) = args.subcommand().expect("a format is required");
        let input = PathBuf::from(args.get_one::<String>("json_file").expect("required"));
        let output = args.get_one::<String>("output").map_or_else(|| input.with_extension(format), PathBuf::from);
        let dictionary = groundkit_core::offline::dictionary_path(env)?;
        if let Some(refused) = begin("Converting", "json-file", &input, &dictionary, &output, format) {
            return Ok(refused);
        }
        finish((|| {
            let bytes = groundkit_core::offline::read_file(&input)?;
            let file = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", input.display()))?;
            let dict = ParamDictionary::load(&dictionary)?;
            let values = dict.select(&file, args.get_flag("defaults"))?;
            let out = match format {
                "dat" => dict.to_dat(&values)?,
                _ => to_seq(&values, args.get_flag("save"))?.into_bytes(),
            };
            write_file(&output, &out)
        })())
    }
}

struct DecodeCommand;

impl Subcommand for DecodeCommand {
    fn command(&self) -> Command {
        Command::new("prm-decode")
            .about("Decode a parameter database file (as fprime-prm-decode)")
            .arg(Arg::new("dat_file").required(true).help("Path of the parameter database file"))
            .arg(
                Arg::new("format")
                    .short('f')
                    .long("format")
                    .value_parser(["json", "text", "csv"])
                    .default_value("json")
                    .help("Output format"),
            )
            .arg(output_arg())
    }

    fn honours(&self) -> &'static [&'static str] {
        &["dictionary"]
    }

    fn run(&self, args: &ArgMatches, env: &CliEnv) -> Result<ExitCode> {
        let input = PathBuf::from(args.get_one::<String>("dat_file").expect("required"));
        let format = args.get_one::<String>("format").expect("has a default").as_str();
        let output = args.get_one::<String>("output").map_or_else(|| input.with_extension(format), PathBuf::from);
        let dictionary = groundkit_core::offline::dictionary_path(env)?;
        if let Some(refused) = begin("Decoding", "dat-file", &input, &dictionary, &output, format) {
            return Ok(refused);
        }
        finish((|| {
            let bytes = groundkit_core::offline::read_file(&input)?;
            let dict = ParamDictionary::load(&dictionary)?;
            let values = dict.from_dat(&bytes)?;
            for param in dict.not_exact(&bytes)? {
                let name = param.full_name();
                groundkit_core::err!(
                    "warning: {name}: the value of the file has no exact JSON (as a string that is not UTF-8, \
                     shown with U+FFFD): prm-write would not write it back unchanged"
                );
            }
            let text = match format {
                "json" => serde_json::to_string_pretty(&to_json(&values)).map_err(|e| e.to_string())?,
                "text" => to_text(&values),
                _ => to_csv(&values),
            };
            write_file(&output, text.as_bytes())
        })())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each parameter of a file was looked for from the first of the dictionary: with 30,000 of them
    /// `prm-write` took 3 s more and `prm-decode` 1 s more.
    #[test]
    fn the_parameters_of_the_dictionary_are_read_once_for_those_of_a_file() {
        const COUNT: u64 = 2000;
        let u16 = json!({"name": "U16", "kind": "integer", "size": 16, "signed": false});
        // Two parameters of one identifier: a file read gives the last by qualified name.
        let mut parameters: Vec<Value> =
            (0..COUNT).map(|i| json!({"name": format!("c{}.P{i}", i % 7), "id": i, "type": u16})).collect();
        parameters.push(json!({"name": "c9.Last", "id": 3, "type": u16}));
        let dictionary =
            ParamDictionary::from_json("test", json!({"typeDefinitions": [], "parameters": parameters})).unwrap();
        let mut file = serde_json::Map::new();
        for i in 0..COUNT {
            let component = file.entry(format!("c{}", i % 7)).or_insert_with(|| json!({}));
            component[format!("P{i}")] = json!(i);
        }
        READ.set(0);
        let values = dictionary.select(&Value::Object(file.clone()), false).unwrap();
        assert_eq!(READ.get(), COUNT as usize + 1);
        assert_eq!(values.len(), COUNT as usize);
        file.insert("c0".into(), json!({"P0": 1, "P1": 1}));
        let refused = dictionary.select(&Value::Object(file), false).map(|_| ()).unwrap_err();
        assert_eq!(refused, "Unable to find param c0.P1 in dictionary");

        let dat = dictionary.to_dat(&values).unwrap();
        READ.set(0);
        let decoded = dictionary.from_dat(&dat).unwrap();
        assert_eq!(READ.get(), COUNT as usize + 1);
        assert_eq!(decoded.len(), COUNT as usize);
        for (param, value) in decoded {
            let name = if param.id == 3 { "c9.Last".to_string() } else { format!("c{}.P{}", param.id % 7, param.id) };
            assert_eq!((param.full_name(), value), (name, json!(param.id)));
        }
    }
}
