use crate::types::{Time, Type};
use crate::Dictionary;
use serde_json::{json, Map, Value};

/// A value that cannot be encoded, or bytes that cannot be decoded, as a given type.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct TypeError(pub String);

fn fail<T>(msg: impl Into<String>) -> Result<T, TypeError> {
    Err(TypeError(msg.into()))
}

/// A cursor over packet bytes. All F Prime wire values are big-endian.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], TypeError> {
        if self.remaining() < n {
            return fail(format!("needed {n} bytes at offset {}, {} left", self.pos, self.remaining()));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// An unsigned big-endian integer of 8, 16, 32 or 64 bits.
    pub fn uint(&mut self, bits: u8) -> Result<u64, TypeError> {
        let bytes = self.take(bits as usize / 8)?;
        Ok(bytes.iter().fold(0u64, |acc, b| (acc << 8) | *b as u64))
    }
}

fn put_uint(out: &mut Vec<u8>, bits: u8, value: u64) {
    let bytes = value.to_be_bytes();
    out.extend_from_slice(&bytes[8 - bits as usize / 8..]);
}

/// A JSON number beyond 64 bits: the JSON reader holds it as a double, and no integer type takes it.
/// The double nearest to an integer just below the least `I64` is that least value, so it counts.
fn beyond_64_bits(n: &serde_json::Number) -> bool {
    n.is_f64() && n.as_f64().is_some_and(|v| v <= -TWO_POW_63 || v >= TWO_POW_63 * 2.0)
}

const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

/// An integer given as a JSON number, or as text read as the Python GDS reads it. A Boolean is not one.
fn int_from_json(value: &Value) -> Option<i128> {
    match value {
        // Beyond 64 bits the value is out of range for every type: an `i128` no type holds says so.
        Value::Number(n) if beyond_64_bits(n) => Some(if n.as_f64() < Some(0.0) { i128::MIN } else { i128::MAX }),
        Value::Number(n) => n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from)),
        Value::String(s) => crate::input::integer(s),
        _ => None,
    }
}

/// What a JSON value is, for a message.
fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a Boolean",
        Value::Number(n) if n.is_f64() => "a number with a fraction",
        Value::Number(_) => "an integer",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// The type rule for the members of an array or a struct given as JSON text: a number, or the text
/// `Dictionary::encode` reads as one, where a number is expected; `true` and `false` are integers too,
/// an integer is a float. The result is the value `Dictionary::encode` takes for the type.
fn typed_json(ty: &Type, value: &Value) -> Result<Value, TypeError> {
    let mismatch = |expected: &str| fail(format!("{expected} is expected, {} found", kind(value)));
    let list = |ty: &Type, value: &Value| match value {
        Value::Array(items) => items.iter().map(|v| typed_json(ty, v)).collect::<Result<Vec<_>, _>>().map(Value::Array),
        _ => fail(format!("an array is expected, {} found", kind(value))),
    };
    match (ty, value) {
        (Type::Int { .. } | Type::Float { .. } | Type::Bool, Value::Bool(_) | Value::String(_)) => Ok(value.clone()),
        // `-0` is read as a number with a fraction, and refused here; a literal beyond 64 bits is
        // refused by `encode`, as out of range.
        (Type::Int { .. }, Value::Number(n)) if !n.is_f64() || beyond_64_bits(n) => Ok(value.clone()),
        (Type::Int { .. }, _) => mismatch("an integer"),
        (Type::Float { .. }, Value::Number(n)) => Ok(json!(n.as_f64().unwrap_or(f64::NAN))),
        (Type::Float { .. }, _) => mismatch("a number"),
        (Type::Bool, _) => mismatch("a Boolean"),
        (Type::String { .. } | Type::Enum { .. }, Value::String(_)) => Ok(value.clone()),
        (Type::String { .. } | Type::Enum { .. }, _) => mismatch("a string"),
        (Type::Array { element, .. }, _) => list(element, value),
        (Type::Struct { members, .. }, Value::Object(given)) => {
            let mut out = Map::new();
            for (name, v) in given {
                let converted = match members.iter().find(|m| &m.name == name) {
                    Some(m) if m.count.is_some() => list(&m.ty, v)?,
                    Some(m) => typed_json(&m.ty, v)?,
                    None => v.clone(),
                };
                out.insert(name.clone(), converted);
            }
            Ok(Value::Object(out))
        }
        (Type::Struct { .. }, _) => mismatch("an object"),
    }
}

/// A decoded value with its 64-bit integers as JSON numbers, for a file: `decode` gives them as text,
/// for pages that hold numbers as doubles.
pub fn exact(ty: &Type, value: Value) -> Value {
    match (ty, value) {
        (Type::Int { .. }, Value::String(text)) => match (text.parse::<i64>(), text.parse::<u64>()) {
            (Ok(number), _) => number.into(),
            (_, Ok(number)) => number.into(),
            _ => text.into(),
        },
        (Type::Array { element, .. }, Value::Array(items)) => items.into_iter().map(|v| exact(element, v)).collect(),
        (Type::Struct { members, .. }, Value::Object(map)) => map
            .into_iter()
            .map(|(name, v)| match (members.iter().find(|m| m.name == name), v) {
                (Some(member), Value::Array(items)) if member.count.is_some() => {
                    (name, items.into_iter().map(|v| exact(&member.ty, v)).collect())
                }
                (Some(member), v) => (name, exact(&member.ty, v)),
                (None, v) => (name, v),
            })
            .collect(),
        (_, value) => value,
    }
}

impl Dictionary {
    /// A time tag: time base, time context, seconds, microseconds.
    pub fn decode_time(&self, r: &mut Reader) -> Result<Time, TypeError> {
        let bits = |name: &str, default: u8| match self.types.get(name) {
            Some(Type::Int { bits, .. }) => *bits,
            _ => default,
        };
        let mut field = |name: &str, default: u8| {
            let value = r.uint(bits(name, default))?;
            u32::try_from(value).or_else(|_| fail(format!("{name}: {value} does not fit 32 bits")))
        };
        Ok(Time {
            base: field("FwTimeBaseStoreType", 16)?,
            context: field("FwTimeContextStoreType", 8)?,
            seconds: r.uint(32)? as u32,
            microseconds: r.uint(32)? as u32,
        })
    }

    /// The largest encoded size of a type: what a telemetry packet reserves for a channel.
    pub fn max_size(&self, ty: &Type) -> usize {
        match ty {
            Type::Int { bits, .. } | Type::Float { bits } => *bits as usize / 8,
            Type::Bool => 1,
            Type::String { max } => self.max_size(&self.size_store).saturating_add(*max),
            Type::Enum { rep, .. } => self.max_size(rep),
            Type::Array { size, element, .. } => size.saturating_mul(self.max_size(element)),
            Type::Struct { members, .. } => members
                .iter()
                .fold(0usize, |sum, m| sum.saturating_add(m.count.unwrap_or(1).saturating_mul(self.max_size(&m.ty)))),
        }
    }

    /// Decode one value of type `ty` from `r`.
    pub fn decode(&self, ty: &Type, r: &mut Reader) -> Result<Value, TypeError> {
        match ty {
            Type::Int { bits, signed } => {
                let raw = r.uint(*bits)?;
                Ok(match (*bits, *signed) {
                    (64, false) => json!(raw.to_string()),
                    (64, true) => json!((raw as i64).to_string()),
                    (_, false) => json!(raw),
                    // Sign-extend from the encoded width.
                    (bits, true) => json!(((raw << (64 - bits)) as i64) >> (64 - bits)),
                })
            }
            Type::Float { bits: 32 } => Ok(crate::text::float_json(f32::from_bits(r.uint(32)? as u32) as f64)),
            Type::Float { .. } => Ok(crate::text::float_json(f64::from_bits(r.uint(64)?))),
            Type::Bool => match r.uint(8)? as u8 {
                b if b == self.bool_true => Ok(json!(true)),
                b if b == self.bool_false => Ok(json!(false)),
                b => fail(format!("invalid boolean byte 0x{b:02X}")),
            },
            Type::String { max } => {
                let Type::Int { bits, .. } = self.size_store else { unreachable!("checked at load") };
                let len = r.uint(bits)? as usize;
                if len > *max {
                    return fail(format!("string length {len} exceeds maximum {max}"));
                }
                // Flight software cuts a string at its size, possibly inside a character: shown, never dropped.
                Ok(json!(String::from_utf8_lossy(r.take(len)?)))
            }
            Type::Enum { name, rep, constants } => {
                let raw = int_from_json(&self.decode(rep, r)?).unwrap_or_default();
                match constants.iter().find(|(_, v)| *v == raw) {
                    Some((constant, _)) => Ok(json!(constant)),
                    None => fail(format!("{raw} is not a constant of enum {name}")),
                }
            }
            Type::Array { size, element, .. } => {
                (0..*size).map(|_| self.decode(element, r)).collect::<Result<Vec<_>, _>>().map(Value::Array)
            }
            Type::Struct { members, .. } => {
                let mut out = Map::new();
                for m in members {
                    let value = match m.count {
                        None => self.decode(&m.ty, r)?,
                        Some(n) => Value::Array((0..n).map(|_| self.decode(&m.ty, r)).collect::<Result<_, _>>()?),
                    };
                    out.insert(m.name.clone(), value);
                }
                Ok(Value::Object(out))
            }
        }
    }

    /// Encode `value` as type `ty`, appending to `out`. The value is validated against the type.
    pub fn encode(&self, ty: &Type, value: &Value, out: &mut Vec<u8>) -> Result<(), TypeError> {
        // An array or a struct given as text is JSON, as on a command line.
        let parsed = match (ty, value) {
            (Type::Array { .. } | Type::Struct { .. }, Value::String(text)) => match serde_json::from_str(text) {
                Ok(parsed) => Some(typed_json(ty, &parsed)?),
                Err(_) => None,
            },
            _ => None,
        };
        let value = parsed.as_ref().unwrap_or(value);
        match ty {
            Type::Int { bits, signed } => {
                let name = format!("{}{bits}", if *signed { 'I' } else { 'U' });
                let Some(v) = int_from_json(value) else {
                    return fail(format!("{value} is not an integer ({name})"));
                };
                let (min, max) = match signed {
                    true => (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1),
                    false => (0, (1i128 << bits) - 1),
                };
                if v < min || v > max {
                    // The number as it was given, whatever its size.
                    let given = value.as_str().map_or_else(|| value.to_string(), |text| text.trim().to_string());
                    return fail(format!("{given} is out of range for {name}"));
                }
                put_uint(out, *bits, v as u64);
            }
            Type::Float { bits } => {
                let v = match value {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => crate::input::float(s),
                    _ => None,
                };
                match (v, bits) {
                    (None, _) => return fail(format!("{value} is not a number (F{bits})")),
                    // A finite value beyond F32 would be sent as infinity.
                    (Some(v), 32) if v.is_finite() && !(v as f32).is_finite() => {
                        return fail(format!("{v} is out of range for F32"));
                    }
                    (Some(v), 32) => put_uint(out, 32, (v as f32).to_bits() as u64),
                    (Some(v), _) => put_uint(out, 64, v.to_bits()),
                }
            }
            Type::Bool => {
                let v = match value {
                    Value::Bool(b) => Some(*b),
                    Value::String(s) => crate::input::boolean(s),
                    _ => None,
                };
                match v {
                    Some(true) => out.push(self.bool_true),
                    Some(false) => out.push(self.bool_false),
                    None => return fail(format!("{value} is not a boolean")),
                }
            }
            Type::String { max } => {
                let Some(s) = value.as_str() else {
                    return fail(format!("{value} is not a string"));
                };
                if s.len() > *max {
                    return fail(format!("string of {} bytes exceeds maximum {max}", s.len()));
                }
                let Type::Int { bits, .. } = self.size_store else { unreachable!("checked at load") };
                // A longer string would be sent with the low bits of its length.
                let longest = u64::MAX >> (64 - u32::from(bits));
                if s.len() as u64 > longest {
                    return fail(format!(
                        "string of {} bytes exceeds the {longest} its U{bits} length counts",
                        s.len()
                    ));
                }
                put_uint(out, bits, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Type::Enum { name, rep, constants } => {
                let found = value.as_str().and_then(|s| constants.iter().find(|(c, _)| c == s));
                match found {
                    Some((_, v)) => self.encode(rep, &json!(v), out)?,
                    None => return fail(format!("{value} is not a constant of enum {name}")),
                }
            }
            Type::Array { name, size, element, .. } => self.encode_list(name, element, *size, value, out)?,
            Type::Struct { name, members } => {
                let Some(map) = value.as_object() else {
                    return fail(format!("{value} is not an object (struct {name})"));
                };
                if let Some(extra) = map.keys().find(|k| !members.iter().any(|m| &m.name == *k)) {
                    return fail(format!("struct {name} has no member {extra}"));
                }
                for m in members {
                    let Some(v) = map.get(&m.name) else {
                        return fail(format!("struct {name}: member {} is missing", m.name));
                    };
                    let at = |e: TypeError| TypeError(format!("{name}.{}: {}", m.name, e.0));
                    match m.count {
                        None => self.encode(&m.ty, v, out).map_err(at)?,
                        Some(n) => self.encode_list(&m.name, &m.ty, n, v, out).map_err(at)?,
                    }
                }
            }
        }
        Ok(())
    }

    fn encode_list(
        &self,
        name: &str,
        element: &Type,
        size: usize,
        value: &Value,
        out: &mut Vec<u8>,
    ) -> Result<(), TypeError> {
        match value.as_array() {
            Some(items) if items.len() == size => items.iter().enumerate().try_for_each(|(i, v)| {
                self.encode(element, v, out).map_err(|e| TypeError(format!("{name}[{i}]: {}", e.0)))
            }),
            _ => fail(format!("{value} is not an array of {size} elements ({name})")),
        }
    }
}

/// A command turned into bytes by `Dictionary::encode_command`.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedCommand {
    pub opcode: u32,
    /// The opcode then the arguments, as they go in a command packet after the packet type.
    pub bytes: Vec<u8>,
    /// The arguments by name in declaration order, as sent: decoded back from `bytes`.
    pub args: Map<String, Value>,
}

impl Dictionary {
    /// Encode the command `name`: the opcode, then the arguments in declaration order.
    /// `args` is a list in declaration order, an object by argument name, or null for none.
    /// Used by the command encoder and by the sequence compiler.
    pub fn encode_command(&self, name: &str, args: &Value) -> Result<EncodedCommand, TypeError> {
        let command = self.command(name).ok_or_else(|| TypeError(format!("unknown command {name}")))?;
        let params = &command.params;
        let count = |n: usize| match n == params.len() {
            true => Ok(()),
            false => Err(TypeError(format!("{name} takes {} arguments, {n} given", params.len()))),
        };
        // Arguments in declaration order, whichever way they were given.
        let values: Vec<&Value> = match args {
            Value::Null => count(0).map(|_| Vec::new())?,
            Value::Array(values) => count(values.len()).map(|_| values.iter().collect())?,
            Value::Object(by_name) => {
                if let Some(extra) = by_name.keys().find(|k| !params.iter().any(|p| p.name == **k)) {
                    return Err(TypeError(format!("{name} has no argument {extra}")));
                }
                let find = |p: &crate::Param| {
                    by_name.get(&p.name).ok_or_else(|| TypeError(format!("argument {} is missing", p.name)))
                };
                params.iter().map(find).collect::<Result<_, _>>()?
            }
            _ => return Err(TypeError("\"args\" is neither a list nor an object".into())),
        };
        let mut bytes = Vec::new();
        let opcode_type = self.config_type("FwOpcodeType", Type::U32);
        self.encode(&opcode_type, &json!(command.opcode), &mut bytes)
            .map_err(|e| TypeError(format!("opcode: {}", e.0)))?;
        let mut sent = Map::new();
        for (param, value) in params.iter().zip(values) {
            let start = bytes.len();
            self.encode(&param.ty, value, &mut bytes)
                .map_err(|e| TypeError(format!("argument {}: {}", param.name, e.0)))?;
            // What was sent, not what was asked: decode the bytes just written.
            let decoded = self.decode(&param.ty, &mut Reader::new(&bytes[start..]));
            sent.insert(param.name.clone(), decoded.unwrap_or_else(|_| value.clone()));
        }
        Ok(EncodedCommand { opcode: command.opcode, bytes, args: sent })
    }
}
