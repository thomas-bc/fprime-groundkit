use crate::types::{str_field, u64_field, Channel, Command, Event, Member, Param, Type};
use crate::Dictionary;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A dictionary that cannot be used. The message names the file and the first problem (LNK-2).
#[derive(Debug, thiserror::Error)]
#[error("dictionary {file}: {problem}")]
pub struct DictError {
    pub file: String,
    pub problem: String,
}

impl Dictionary {
    pub fn load(path: &Path) -> Result<Dictionary, DictError> {
        let file = path.display().to_string();
        let text =
            std::fs::read_to_string(path).map_err(|e| DictError { file: file.clone(), problem: e.to_string() })?;
        Self::parse(&file, &text)
    }

    /// Parse dictionary text; `file` is used in error messages only.
    pub fn parse(file: &str, text: &str) -> Result<Dictionary, DictError> {
        let err = |problem: String| DictError { file: file.to_string(), problem };
        if text.trim_start().starts_with('<') {
            return Err(err("an XML dictionary is not read: F Prime v3.5 and newer build a JSON dictionary".into()));
        }
        let json: Value = serde_json::from_str(text).map_err(|e| err(e.to_string()))?;
        if !json.is_object() {
            return Err(err("top level is not an object".into()));
        }
        let resolver = Resolver::new(&json).map_err(err)?;
        let mut types = HashMap::new();
        for name in resolver.defs.keys() {
            let ty = resolver.named(name, &mut Vec::new()).map_err(|e| err(format!("type {name}: {e}")))?;
            types.insert(name.to_string(), ty);
        }
        if version_3(&json) {
            types.entry("FwPacketDescriptorType".into()).or_insert(Type::U32);
        }

        let params = |item: &Value| -> Result<Vec<Param>, String> {
            let mut names = HashSet::new();
            list(item, "formalParams")?
                .iter()
                .map(|p| {
                    let name = str_field(p, "name")?;
                    if !names.insert(name) {
                        return Err(format!("duplicate argument {name}"));
                    }
                    let ty = resolver.resolve(&p["type"], &mut Vec::new())?;
                    Ok(Param {
                        name: name.to_string(),
                        declared: declared(&p["type"], &ty),
                        ty,
                        description: description(p),
                    })
                })
                .collect()
        };
        let id32 = |item: &Value, key: &str| -> Result<u32, String> {
            u32::try_from(u64_field(item, key)?).map_err(|_| format!("\"{key}\" exceeds 32 bits"))
        };

        let mut dict = Dictionary {
            commands: Vec::new(),
            events: Vec::new(),
            channels: Vec::new(),
            command_by_name: HashMap::new(),
            command_by_opcode: HashMap::new(),
            event_by_id: HashMap::new(),
            channel_by_id: HashMap::new(),
            packets: HashMap::new(),
            bool_true: constant(&json, "FW_SERIALIZE_TRUE_VALUE", 0xFF).map_err(err)?,
            bool_false: constant(&json, "FW_SERIALIZE_FALSE_VALUE", 0x00).map_err(err)?,
            size_store: types.get("FwSizeStoreType").cloned().unwrap_or(Type::U16),
            types,
            json: Value::Null,
        };
        if !matches!(dict.size_store, Type::Int { signed: false, .. }) {
            return Err(err("FwSizeStoreType is not an unsigned integer".into()));
        }

        for (i, item) in list(&json, "commands").map_err(err)?.iter().enumerate() {
            let at = |e: String| err(format!("commands[{i}]: {e}"));
            let cmd = Command {
                name: str_field(item, "name").map_err(at)?.to_string(),
                opcode: id32(item, "opcode").map_err(at)?,
                params: params(item).map_err(at)?,
                description: description(item),
            };
            if dict.command_by_name.insert(cmd.name.clone(), i).is_some()
                || dict.command_by_opcode.insert(cmd.opcode, i).is_some()
            {
                return Err(at(format!("duplicate command {}", cmd.name)));
            }
            dict.commands.push(cmd);
        }
        let mut event_names = HashSet::new();
        for (i, item) in list(&json, "events").map_err(err)?.iter().enumerate() {
            let at = |e: String| err(format!("events[{i}]: {e}"));
            let event = Event {
                name: str_field(item, "name").map_err(at)?.to_string(),
                id: id32(item, "id").map_err(at)?,
                severity: str_field(item, "severity").map_err(at)?.to_string(),
                format: str_field(item, "format").map_err(at)?.to_string(),
                params: params(item).map_err(at)?,
                description: description(item),
            };
            let named = |e: String| err(format!("event {}: {e}", event.name));
            crate::text::check_format(&event.format).map_err(named)?;
            if dict.event_by_id.insert(event.id, i).is_some() {
                return Err(at(format!("duplicate event id {}", event.id)));
            }
            if !event_names.insert(event.name.clone()) {
                return Err(at(format!("duplicate event {}", event.name)));
            }
            dict.events.push(event);
        }
        let mut channel_by_name = HashMap::new();
        for (i, item) in list(&json, "telemetryChannels").map_err(err)?.iter().enumerate() {
            let at = |e: String| err(format!("telemetryChannels[{i}]: {e}"));
            let ty = resolver.resolve(&item["type"], &mut Vec::new()).map_err(at)?;
            let channel = Channel {
                name: str_field(item, "name").map_err(at)?.to_string(),
                id: id32(item, "id").map_err(at)?,
                declared: declared(&item["type"], &ty),
                ty,
                description: description(item),
                format: item["format"].as_str().map(str::to_string),
            };
            let named = |e: String| err(format!("channel {}: {e}", channel.name));
            channel.format.as_deref().map_or(Ok(()), crate::text::check_format).map_err(named)?;
            if dict.channel_by_id.insert(channel.id, i).is_some() {
                return Err(at(format!("duplicate channel id {}", channel.id)));
            }
            read();
            if channel_by_name.insert(channel.name.clone(), i).is_some() {
                return Err(at(format!("duplicate channel {}", channel.name)));
            }
            dict.channels.push(channel);
        }
        // Telemetry packets are optional; the first packet set is the one in use.
        let none = Vec::new();
        let packets = json["telemetryPacketSets"][0]["members"].as_array().unwrap_or(&none);
        // Parameters are optional; the tools that write and read parameter files find one by name or identifier.
        let (mut names, mut ids) = (HashSet::new(), HashSet::new());
        for (i, item) in json["parameters"].as_array().unwrap_or(&none).iter().enumerate() {
            let at = |e: String| err(format!("parameters[{i}]: {e}"));
            if let Some(name) = item["name"].as_str().filter(|name| !names.insert(*name)) {
                return Err(at(format!("duplicate parameter {name}")));
            }
            if item["id"].as_u64().is_some_and(|id| !ids.insert(id)) {
                return Err(at(format!("duplicate parameter id {}", item["id"])));
            }
        }
        for (i, item) in packets.iter().enumerate() {
            let at = |e: String| err(format!("telemetryPacketSets[0].members[{i}]: {e}"));
            let mut members = Vec::new();
            for name in list(item, "members").map_err(at)? {
                let index = name.as_str().and_then(|name| channel_by_name.get(name)).copied();
                members.push(index.ok_or_else(|| at(format!("unknown channel {name}")))?);
            }
            if dict.packets.insert(id32(item, "id").map_err(at)?, members).is_some() {
                return Err(at("duplicate packet id".into()));
            }
        }
        dict.json = json;
        Ok(dict)
    }
}

/// A required top-level array; absent sections are an error so a wrong file is caught early.
/// The annotation of a definition, empty when it has none.
fn description(item: &Value) -> String {
    item["annotation"].as_str().unwrap_or_default().to_string()
}

/// The name a type reference gives its type; a reference without one has the name of the type.
fn declared(reference: &Value, ty: &Type) -> String {
    reference["name"].as_str().map_or_else(|| ty.name(), str::to_string)
}

#[cfg(test)]
thread_local! {
    /// How many channels were read to find those of the telemetry packets.
    static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read() {
    #[cfg(test)]
    READ.set(READ.get() + 1);
}

fn list<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v[key].as_array().ok_or_else(|| format!("missing array \"{key}\""))
}

/// A dictionary of F Prime v3 (the JSON dictionary is of v3.5 and v3.6), by its `frameworkVersion`: it does
/// not hold the framework types, and the packet type field of that flight software is 4 bytes, not 2.
fn version_3(json: &Value) -> bool {
    let version = json["metadata"]["frameworkVersion"].as_str().unwrap_or("");
    let major = version.trim_start_matches('v').split('.').next().unwrap_or("");
    major.parse::<u32>().is_ok_and(|major| major == 3)
}

fn constant(json: &Value, name: &str, default: u8) -> Result<u8, String> {
    let found = json["constants"].as_array().and_then(|c| c.iter().find(|c| c["qualifiedName"] == name));
    match found {
        None => Ok(default),
        Some(c) => c["value"]
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| format!("constant {name} is not a byte value")),
    }
}

/// Deepest nesting of named types.
const MAX_DEPTH: usize = 64;
/// Most type nodes one type may expand to.
const MAX_NODES: usize = 100_000;
/// Most type nodes all the types, arguments and channels of one dictionary may expand to together: each
/// use of a type holds its own expansion, so that the bound of one type does not bound the dictionary.
const MAX_TOTAL_NODES: usize = 1_000_000;
/// Most members of a struct.
const MAX_MEMBERS: usize = 10_000;
/// Largest encoded size of one type, in bytes.
const MAX_TYPE_SIZE: usize = 1 << 20;

/// The largest encoded size of a type, with 8 bytes for a string length; `None` on overflow.
fn wire_size(ty: &Type) -> Option<usize> {
    match ty {
        Type::Int { bits, .. } | Type::Float { bits } => Some(*bits as usize / 8),
        Type::Bool => Some(1),
        Type::String { max } => max.checked_add(8),
        Type::Enum { rep, .. } => wire_size(rep),
        Type::Array { size, element, .. } => size.checked_mul(wire_size(element)?),
        Type::Struct { members, .. } => members
            .iter()
            .try_fold(0usize, |sum, m| sum.checked_add(m.count.unwrap_or(1).checked_mul(wire_size(&m.ty)?)?)),
    }
}

/// A count or size of the dictionary as `usize`, refused when it cannot be one.
fn count(v: &Value, key: &str) -> Result<usize, String> {
    usize::try_from(u64_field(v, key)?).map_err(|_| format!("\"{key}\" is too large"))
}

impl Dictionary {
    /// The type a reference of this dictionary names: `{"name": "U32", "kind": "integer", ...}`.
    pub fn type_of(&self, reference: &Value) -> Result<Type, String> {
        Resolver::new(&self.json)?.resolve(reference, &mut Vec::new()).and_then(bounded)
    }

    /// The types that references of this dictionary name, bounded together as the types of the
    /// dictionary are; the error is the place of the first reference refused, and why.
    pub fn types_of<'a>(
        &'a self,
        references: impl IntoIterator<Item = &'a Value>,
    ) -> Result<Vec<Type>, (usize, String)> {
        let resolver = Resolver::new(&self.json).map_err(|e| (0, e))?;
        let resolve = |(i, r)| resolver.resolve(r, &mut Vec::new()).and_then(bounded).map_err(|e| (i, e));
        references.into_iter().enumerate().map(resolve).collect()
    }
}

/// Refuse a type too large to be a real one, before anything allocates for it.
fn bounded(ty: Type) -> Result<Type, String> {
    match wire_size(&ty) {
        Some(size) if size <= MAX_TYPE_SIZE => Ok(ty),
        _ => Err(format!("encoded size exceeds {MAX_TYPE_SIZE} bytes")),
    }
}

/// Expands type references into `Type` trees, refusing a type that contains itself
/// and a type that is too deep or too large (a hostile or damaged dictionary).
struct Resolver<'a> {
    defs: HashMap<&'a str, &'a Value>,
    /// Type nodes made since the outermost `resolve` or `named` began.
    nodes: std::cell::Cell<usize>,
    /// Type nodes made since the resolver was made.
    total: std::cell::Cell<usize>,
}

impl<'a> Resolver<'a> {
    fn new(json: &'a Value) -> Result<Self, String> {
        let mut defs = HashMap::new();
        for (i, def) in list(json, "typeDefinitions")?.iter().enumerate() {
            let name = str_field(def, "qualifiedName").map_err(|e| format!("typeDefinitions[{i}]: {e}"))?;
            if defs.insert(name, def).is_some() {
                return Err(format!("typeDefinitions[{i}]: duplicate type {name}"));
            }
        }
        Ok(Resolver { defs, nodes: Default::default(), total: Default::default() })
    }

    /// Resolve a type reference: `{"kind": "integer", ...}` and the like.
    fn resolve(&self, r: &'a Value, stack: &mut Vec<&'a str>) -> Result<Type, String> {
        if stack.is_empty() {
            self.nodes.set(0);
        }
        self.nodes.set(self.nodes.get() + 1);
        if self.nodes.get() > MAX_NODES {
            return Err(format!("expands to more than {MAX_NODES} types"));
        }
        self.total.set(self.total.get() + 1);
        if self.total.get() > MAX_TOTAL_NODES {
            return Err(format!("the dictionary expands to more than {MAX_TOTAL_NODES} types in all"));
        }
        let bits = |allowed: &[u64]| -> Result<u8, String> {
            let size = u64_field(r, "size")?;
            if allowed.contains(&size) {
                Ok(size as u8)
            } else {
                Err(format!("unsupported size {size}"))
            }
        };
        match str_field(r, "kind")? {
            "integer" => Ok(Type::Int {
                bits: bits(&[8, 16, 32, 64])?,
                signed: r["signed"].as_bool().ok_or("missing boolean field \"signed\"")?,
            }),
            "float" => Ok(Type::Float { bits: bits(&[32, 64])? }),
            "bool" => Ok(Type::Bool),
            "string" => bounded(Type::String { max: count(r, "size")? }),
            "qualifiedIdentifier" => self.named(str_field(r, "name")?, stack),
            other => Err(format!("unknown type kind \"{other}\"")),
        }
    }

    fn named(&self, name: &'a str, stack: &mut Vec<&'a str>) -> Result<Type, String> {
        let (name, def) =
            self.defs.get_key_value(name).map(|(k, v)| (*k, *v)).ok_or_else(|| format!("undefined type {name}"))?;
        if stack.contains(&name) {
            return Err(format!("type {name} contains itself"));
        }
        if stack.len() >= MAX_DEPTH {
            return Err(format!("type {name} is nested more than {MAX_DEPTH} deep"));
        }
        if stack.is_empty() {
            self.nodes.set(0);
        }
        stack.push(name);
        let ty = self.definition(name, def, stack).map_err(|e| match stack.len() {
            1 => e,
            _ => format!("in {name}: {e}"),
        });
        stack.pop();
        ty
    }

    fn definition(&self, name: &'a str, def: &'a Value, stack: &mut Vec<&'a str>) -> Result<Type, String> {
        match str_field(def, "kind")? {
            "alias" => self.resolve(&def["type"], stack),
            "enum" => {
                let rep = self.resolve(&def["representationType"], stack)?;
                if !matches!(rep, Type::Int { .. }) {
                    return Err("enum representation is not an integer".into());
                }
                let (mut names, mut values) = (HashSet::new(), HashSet::new());
                let constants = list(def, "enumeratedConstants")?
                    .iter()
                    .map(|c| {
                        let value = &c["value"];
                        let value = value.as_i64().map(i128::from).or_else(|| value.as_u64().map(i128::from));
                        let (name, value) = (str_field(c, "name")?, value.ok_or("enum constant without value")?);
                        if !names.insert(name) {
                            return Err(format!("duplicate enum constant {name}"));
                        }
                        if !values.insert(value) {
                            return Err(format!("duplicate enum constant value {value} ({name})"));
                        }
                        Ok((name.to_string(), value))
                    })
                    .collect::<Result<_, String>>()?;
                Ok(Type::Enum { name: name.to_string(), rep: Box::new(rep), constants })
            }
            "array" => {
                let element = self.resolve(&def["elementType"], stack)?;
                if wire_size(&element) == Some(0) {
                    return Err("array element has no size".into());
                }
                let format = def["elementType"]["format"].as_str().map(str::to_string);
                format.as_deref().map_or(Ok(()), crate::text::check_format)?;
                bounded(Type::Array {
                    name: name.to_string(),
                    size: count(def, "size")?,
                    element: Box::new(element),
                    format,
                })
            }
            "struct" => {
                let map = def["members"].as_object().ok_or("missing \"members\"")?;
                if map.len() > MAX_MEMBERS {
                    return Err(format!("more than {MAX_MEMBERS} members"));
                }
                let mut members = Vec::new();
                let mut by_index = HashMap::new();
                for (member, spec) in map {
                    let index = u64_field(spec, "index")?;
                    if let Some(first) = by_index.insert(index, member) {
                        return Err(format!("member {member}: duplicate index {index} (member {first})"));
                    }
                    let ty = self.resolve(&spec["type"], stack).map_err(|e| format!("member {member}: {e}"))?;
                    let count = match spec.get("size") {
                        Some(_) => Some(count(spec, "size").map_err(|e| format!("member {member}: {e}"))?),
                        None => None,
                    };
                    if count.is_some() && wire_size(&ty) == Some(0) {
                        return Err(format!("member {member}: array element has no size"));
                    }
                    let format = spec["format"].as_str().map(str::to_string);
                    format
                        .as_deref()
                        .map_or(Ok(()), crate::text::check_format)
                        .map_err(|e| format!("member {member}: {e}"))?;
                    let description = spec["annotation"].as_str().map(str::to_string);
                    members.push((index, Member { name: member.clone(), ty, count, format, description }));
                }
                // Wire order is the "index" field, not the order of the JSON object.
                members.sort_by_key(|(index, _)| *index);
                bounded(Type::Struct { name: name.to_string(), members: members.into_iter().map(|(_, m)| m).collect() })
            }
            other => Err(format!("unknown type definition kind \"{other}\"")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Each member of a packet was looked for from the first channel: 30,000 channels in packets added 2 s
    /// to each start of a GDS and of a tool that reads the dictionary.
    #[test]
    fn the_channels_are_read_once_for_the_members_of_the_packets() {
        const COUNT: usize = 2000;
        let u8 = json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
        let named = |i: usize| format!("a.b.N{i}");
        let channels: Vec<Value> = (0..COUNT).map(|i| json!({"name": named(i), "id": i, "type": u8})).collect();
        let packets: Vec<Value> = (0..COUNT / 10)
            .map(|p| {
                json!({"name": format!("P{p}"), "id": p, "group": 1,
                "members": (0..10).map(|m| named(COUNT - 1 - (p * 10 + m))).collect::<Vec<_>>()})
            })
            .collect();
        let written = json!({"typeDefinitions": [], "commands": [], "events": [], "telemetryChannels": channels,
            "telemetryPacketSets": [{"name": "All", "members": packets}]});
        READ.set(0);
        let dictionary = Dictionary::parse("test", &written.to_string()).unwrap();
        assert_eq!(READ.get(), COUNT);
        for p in 0..COUNT / 10 {
            let members: Vec<usize> = (0..10).map(|m| COUNT - 1 - (p * 10 + m)).collect();
            assert_eq!(dictionary.packets[&(p as u32)], members);
        }
        let unknown = json!({"typeDefinitions": [], "commands": [], "events": [], "telemetryChannels": [],
            "telemetryPacketSets": [{"name": "All", "members": [{"name": "P", "id": 1, "members": ["a.b.None"]}]}]});
        let refused = Dictionary::parse("test", &unknown.to_string()).map(|_| ()).unwrap_err();
        assert!(
            refused.to_string().ends_with("telemetryPacketSets[0].members[0]: unknown channel \"a.b.None\""),
            "{refused}"
        );
    }
}
