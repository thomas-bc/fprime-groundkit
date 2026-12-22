//! Display text: F Prime format strings filled with decoded values.

use crate::types::Type;
use crate::Dictionary;
use serde_json::Value;

/// A decoded value as text: a number and a Boolean as JSON writes them, text as it is, an array and a
/// struct as JSON.
fn plain(ty: &Type, value: &Value) -> String {
    match (ty, value) {
        // A 32-bit float is carried as the 64-bit number of the same value: its digits are those of 32 bits.
        (Type::Float { bits: 32 }, Value::Number(n)) => float_text(short32(n.as_f64().unwrap_or(0.0))),
        (Type::Float { .. }, Value::Number(n)) => float_text(n.as_f64().unwrap_or(0.0)),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

/// A channel value for display: in arrays and structs a leaf with a format string (of its array
/// element or struct member) is that text. A leaf without one is text too when `all_text`, and
/// otherwise the value as the record has it.
fn leaves_shown(dict: &Dictionary, ty: &Type, value: &Value, format: Option<&str>, all_text: bool) -> Value {
    let list = |ty: &Type, items: &[Value], format: Option<&str>| {
        Value::Array(items.iter().map(|v| leaves_shown(dict, ty, v, format, all_text)).collect())
    };
    match (ty, value) {
        (Type::Array { element, format, .. }, Value::Array(items)) => list(element, items, format.as_deref()),
        (Type::Struct { members, .. }, Value::Object(fields)) => Value::Object(
            members
                .iter()
                .filter_map(|m| Some((m, fields.get(&m.name)?)))
                .map(|(m, v)| match (m.count, v) {
                    (Some(_), Value::Array(items)) => (m.name.clone(), list(&m.ty, items, m.format.as_deref())),
                    _ => (m.name.clone(), leaves_shown(dict, &m.ty, v, m.format.as_deref(), all_text)),
                })
                .collect(),
        ),
        _ => match format {
            Some(format) => Value::String(dict.format(format, &[(ty, value)])),
            None if all_text => Value::String(plain(ty, value)),
            None => value.clone(),
        },
    }
}

/// The number with the fewest digits that is `v` as a 32-bit float: `-3.4e38` for `-3.3999999521443642e38`.
/// A number that is no 32-bit float (never out of a decoder) is left as it is.
fn short32(v: f64) -> f64 {
    let narrow = v as f32;
    if !narrow.is_finite() || f64::from(narrow) != v {
        return v;
    }
    narrow.to_string().parse().unwrap_or(v)
}

/// The shortest text that reads back as `v`; `NaN`, `Infinity` and `-Infinity` for what is no number.
pub fn float_text(v: f64) -> String {
    float_json(v).as_str().map_or_else(|| float_json(v).to_string(), str::to_string)
}

/// A float as the network API carries it (API-4): a number, or `"NaN"`, `"Infinity"`, `"-Infinity"`.
pub fn float_json(v: f64) -> Value {
    if v.is_nan() {
        Value::from("NaN")
    } else if v.is_infinite() {
        Value::from(if v > 0.0 { "Infinity" } else { "-Infinity" })
    } else {
        Value::from(v)
    }
}

/// Rust writes `1.5e7` and `1.5e-7`; Python and C write `1.5e+07` and `1.5e-07`.
fn exponent(text: String) -> String {
    let Some((mantissa, exp)) = text.split_once(['e', 'E']) else {
        return text;
    };
    let letter = if text.contains('E') { 'E' } else { 'e' };
    let (sign, digits) = match exp.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exp),
    };
    format!("{mantissa}{letter}{sign}{digits:0>2}")
}

/// `%g` as C and Python write it: `precision` significant digits, the exponent form
/// when the exponent is below -4 or not below the precision, trailing zeros removed.
fn general(v: f64, precision: usize, upper: bool) -> String {
    let precision = precision.max(1);
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.into();
    }
    // The exponent after rounding to the precision.
    let scientific = format!("{:.*e}", precision - 1, v);
    let exp: i32 = scientific.split_once('e').and_then(|(_, e)| e.parse().ok()).unwrap_or(0);
    let trim = |text: &str| match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => text.to_string(),
    };
    if exp < -4 || exp >= precision as i32 {
        let (mantissa, _) = scientific.split_once('e').unwrap_or((&scientific, ""));
        let text = exponent(format!("{}e{exp}", trim(mantissa)));
        return if upper { text.to_uppercase() } else { text };
    }
    trim(&format!("{:.*}", (precision as i32 - 1 - exp).max(0) as usize, v))
}

/// Largest width and precision of a replacement field: more is left as written.
const MAX_FIELD: usize = 512;

/// The first replacement field of `template` that asks for more than `MAX_FIELD`
/// characters, so the dictionary loader can name the definition that holds it.
pub(crate) fn check_format(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix('{') {
            rest = after;
            continue;
        }
        let Some(end) = tail.find('}') else { break };
        let field = &tail[..end];
        let too_long = field
            .split(|c: char| !c.is_ascii_digit())
            .any(|digits| digits.len() > 3 || digits.parse::<usize>().is_ok_and(|n| n > MAX_FIELD));
        if too_long {
            return Err(format!("format field {{{field}}}: width or precision above {MAX_FIELD}"));
        }
        rest = &tail[end + 1..];
    }
    Ok(())
}

/// One value under a conversion such as `x`, `04X` or `.2f`, as Python's `format`
/// fills it (the Python GDS turns `{04X}` into `{:04X}`); `None` when they do not fit.
fn convert(spec: &str, ty: &Type, value: &Value) -> Option<String> {
    let conversion = spec.chars().last()?;
    let mut rest = &spec[..spec.len() - conversion.len_utf8()];
    // Python takes no sign before a character.
    let plus = rest.starts_with('+') && !matches!(conversion, 'c' | 'C');
    rest = rest.strip_prefix('+').unwrap_or(rest);
    let (width, precision) = match rest.split_once('.') {
        Some((w, p)) => (w, Some(p.parse::<usize>().ok()?)),
        None => (rest, None),
    };
    let zero = width.starts_with('0');
    let width: usize = if width.is_empty() { 0 } else { width.parse().ok()? };
    if width > MAX_FIELD || precision.is_some_and(|p| p > MAX_FIELD) {
        return None;
    }
    let int = || match value {
        Value::Number(n) => n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from)),
        Value::String(s) if matches!(ty, Type::Int { .. }) => s.parse::<i128>().ok(),
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    };
    let number = || match (ty, value) {
        (Type::Float { .. }, Value::String(s)) => Some(match s.as_str() {
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            _ => f64::NAN,
        }),
        _ => value.as_f64().or_else(|| int().map(|i| i as f64)),
    };
    // Sign and magnitude apart: Python writes -255 as `-ff`, and pads after the sign.
    let signed = |negative: bool, digits: String| (negative, digits);
    let magnitude = |i: i128, digits: fn(u128) -> String| signed(i < 0, digits(i.unsigned_abs()));
    let float = |digits: &dyn Fn(f64) -> String| {
        let v = number()?;
        let text = match v {
            v if v.is_nan() => "nan".to_string(),
            v if v.is_infinite() => "inf".to_string(),
            v => digits(v.abs()),
        };
        let text = if conversion.is_uppercase() { text.to_uppercase() } else { text };
        Some(signed(v.is_sign_negative() && !v.is_nan(), text))
    };
    let precision_or_6 = precision.unwrap_or(6);
    let (negative, digits) = match conversion {
        'd' | 'D' | 'u' => magnitude(int()?, |i| i.to_string()),
        'x' => magnitude(int()?, |i| format!("{i:x}")),
        'X' => magnitude(int()?, |i| format!("{i:X}")),
        'o' | 'O' => magnitude(int()?, |i| format!("{i:o}")),
        'c' | 'C' => (false, char::from_u32(u32::try_from(int()?).ok()?)?.to_string()),
        'f' | 'F' => float(&|v| format!("{v:.precision_or_6$}"))?,
        'e' | 'E' => float(&|v| exponent(format!("{v:.precision_or_6$e}")))?,
        'g' | 'G' => float(&|v| general(v, precision_or_6, false))?,
        _ => return None,
    };
    let sign = match (negative, plus) {
        (true, _) => "-",
        (false, true) => "+",
        (false, false) => "",
    };
    // Numbers and characters are right-aligned in their width; zeros go between the sign and the digits.
    Some(match zero {
        true => format!("{sign}{digits:0>pad$}", pad = width.saturating_sub(sign.len())),
        false => format!("{:>width$}", format!("{sign}{digits}")),
    })
}

impl Dictionary {
    /// The value as text, without a format string.
    pub fn display(&self, ty: &Type, value: &Value) -> String {
        plain(ty, value)
    }

    /// The value of a channel as text, without a format string. An array or a struct is written as
    /// JSON: a member without a format string as the record has it (`[0,1]`), one with as its text.
    pub fn display_channel(&self, ty: &Type, value: &Value) -> String {
        match ty {
            Type::Array { .. } | Type::Struct { .. } => leaves_shown(self, ty, value, None, false).to_string(),
            _ => plain(ty, value),
        }
    }

    /// The members of an array or struct channel value, each leaf as its text. `None` for a scalar.
    pub fn display_channel_members(&self, ty: &Type, value: &Value) -> Option<Value> {
        matches!(ty, Type::Array { .. } | Type::Struct { .. }).then(|| leaves_shown(self, ty, value, None, true))
    }

    /// Fill an FPP format string: `{}` takes the next value as it is, `{x}`, `{.2f}`
    /// and the like convert it, `{{` and `}}` are braces. A replacement field that does
    /// not fit its value is left as written; the next field takes the next value.
    pub fn format(&self, template: &str, values: &[(&Type, &Value)]) -> String {
        let mut out = String::new();
        let mut values = values.iter();
        let mut rest = template;
        while let Some(at) = rest.find(['{', '}']) {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            if tail.starts_with("{{") || tail.starts_with("}}") {
                out.push_str(&tail[..1]);
                rest = &tail[2..];
                continue;
            }
            let end = tail[1..].find(['{', '}']).map_or(0, |at| at + 1);
            if !(tail.starts_with('{') && tail[end..].starts_with('}')) {
                // A `}` alone, or a `{` that is not closed before the next: no field.
                out.push_str(&tail[..1]);
                rest = &tail[1..];
                continue;
            }
            let filled = values.next().and_then(|(ty, value)| match end {
                1 => Some(plain(ty, value)),
                _ => convert(&tail[1..end], ty, value),
            });
            match filled {
                Some(text) => out.push_str(&text),
                None => out.push_str(&tail[..=end]),
            }
            rest = &tail[end + 1..];
        }
        out.push_str(rest);
        out
    }
}
