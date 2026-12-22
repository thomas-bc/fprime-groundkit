//! The lines the prompt prints: records of the stream, and the definitions of the dictionary.

use crate::filter::found;
use crate::line::List;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use groundkit_core::dictionary::{Param, Type};
use groundkit_core::kinds::{self, ChannelBody, CommandBody, EventBody};
use groundkit_core::serde_json::Value;
use groundkit_core::Dictionary;

/// `text` as a terminal may be given it. Everything `fprime-gk repl` and `fprime-gk tui` print that comes
/// from flight, from the dictionary or from what the operator typed goes through here, once.
///
/// It is `groundkit_core::visible`, the rule of every text output of fprime-gk: C0 and DEL as `\x1b`, `\r`,
/// `\n`, `\t`, a backslash doubled, and C1, the separators of lines, the marks of text direction
/// and the characters of no width as `\u{9b}`. Other valid text is unchanged.
pub fn visible(text: &str) -> String {
    groundkit_core::visible(text).into_owned()
}

pub fn flight_time(record: &Value) -> String {
    groundkit_core::flight_time_text(&record["flight_time"]).0
}

/// Whether `c` may enter a line being typed: it is shown as it is. A backslash is, and is doubled
/// only where the line is printed again, beside text that may hold escapes.
pub fn typed(c: char) -> bool {
    c == '\\' || visible(c.encode_utf8(&mut [0; 4])) == c.to_string()
}

/// What a pasted character puts in the line, at the prompt and on the screen alike: a line break
/// or a tab is a space, so nothing pasted runs before Enter; what `typed` refuses is left out.
pub fn pasted(c: char) -> Option<char> {
    match c {
        '\r' | '\n' | '\t' => Some(' '),
        c => typed(c).then_some(c),
    }
}

/// An event as a terminal may be given it, with its severity in colour when `colour` is set.
pub fn event(record: &Value, colour: bool) -> String {
    let body: EventBody = kinds::read(&record["body"]);
    let code = match body.severity.as_str() {
        "FATAL" | "WARNING_HI" => "31",
        "WARNING_LO" => "33",
        "COMMAND" => "32",
        "ACTIVITY_HI" => "36",
        _ => "0",
    };
    let severity = visible(&body.severity);
    let shown = if colour { format!("\x1b[{code}m{severity}\x1b[0m") } else { severity };
    let rest = visible(&format!("{}: {}", body.name, body.display_text));
    format!("{} EVENT {shown} {rest}", flight_time(record))
}

/// Not yet `visible`, as `command` and the lists below: `View::line` and `Session::handle` see to it.
pub fn channel(record: &Value) -> String {
    let body: ChannelBody = kinds::read(&record["body"]);
    format!("{} CHAN  {} = {}", flight_time(record), body.name, body.display_text)
}

/// A command record: what was sent, or why it was not.
pub fn command(record: &Value) -> String {
    let body: CommandBody = kinds::read(&record["body"]);
    let outcome = match body.outcome.as_deref().unwrap_or_default() {
        "sent" => {
            let packet =
                groundkit_core::hex(&STANDARD.decode(record["raw"].as_str().unwrap_or_default()).unwrap_or_default());
            format!("sent, opcode {}, packet {packet}", body.opcode)
        }
        other => format!("{other}: {}", body.reason.as_deref().unwrap_or_default()),
    };
    let time = record["ground_time"].as_str().unwrap_or_default();
    format!("{time} CMD   {} {} by {}: {outcome}", body.name, body.args, body.client.as_deref().unwrap_or_default())
}

/// The type as the dictionary names it, a string with its size.
fn type_name(declared: &str, ty: &Type) -> String {
    match ty {
        Type::String { max } => format!("string[{max}]"),
        _ => declared.to_string(),
    }
}

fn parameter(p: &Param) -> String {
    format!("{}: {}", p.name, type_name(&p.declared, &p.ty))
}

/// One line per definition whose name fits `pattern`, sorted by name.
pub fn definitions(dictionary: &Dictionary, which: List, pattern: Option<&str>) -> Vec<String> {
    let fits = |name: &str| pattern.is_none_or(|p| found(p, name));
    let mut lines: Vec<String> = match which {
        List::Commands => dictionary
            .commands
            .iter()
            .filter(|c| fits(&c.name))
            .map(|c| {
                let parameters: Vec<String> = c.params.iter().map(parameter).collect();
                format!("{} (0x{:x}) ({})", c.name, c.opcode, parameters.join(", "))
            })
            .collect(),
        List::Events => dictionary
            .events
            .iter()
            .filter(|e| fits(&e.name))
            .map(|e| format!("{} (0x{:x}) {}", e.name, e.id, e.severity))
            .collect(),
        List::Channels => dictionary
            .channels
            .iter()
            .filter(|c| fits(&c.name))
            .map(|c| format!("{} (0x{:x}) {}", c.name, c.id, type_name(&c.declared, &c.ty)))
            .collect(),
    };
    lines.sort();
    lines
}

/// The parameter names of the command called `name`; `None` when the dictionary has no such command.
pub fn command_parameters(dictionary: &Dictionary, name: &str) -> Option<Vec<String>> {
    Some(dictionary.command(name)?.params.iter().map(|p| p.name.clone()).collect())
}

/// How the command called `name` is typed.
pub fn usage(dictionary: &Dictionary, name: &str) -> String {
    let parameters = command_parameters(dictionary, name).unwrap_or_default();
    let parameters: Vec<String> = parameters.iter().map(|p| format!(" <{p}>")).collect();
    format!("usage: cmd {name}{}", parameters.concat())
}

/// `help <name>`: the command, event or channel of that name.
pub fn help(dictionary: &Dictionary, name: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let described = |lines: &mut Vec<String>, description: &str| {
        if !description.is_empty() {
            lines.push(format!("  {description}"));
        }
    };
    if let Some(c) = dictionary.command(name) {
        lines.push(format!("command {name}, opcode {0} (0x{0:x})", c.opcode));
        lines.extend(c.params.iter().map(|p| format!("  {}  {}", parameter(p), p.description).trim_end().to_string()));
        lines.push(usage(dictionary, name));
        described(&mut lines, &c.description);
    }
    if let Some(e) = dictionary.events.iter().find(|e| e.name == name) {
        lines.push(format!("event {name}, id {0} (0x{0:x}), severity {1}", e.id, e.severity));
        lines.push(format!("  format: {}", e.format));
        lines.extend(e.params.iter().map(|p| format!("  {}", parameter(p))));
        described(&mut lines, &e.description);
    }
    if let Some(c) = dictionary.channels.iter().find(|c| c.name == name) {
        lines.push(format!("channel {name}, id {0} (0x{0:x}), type {1}", c.id, type_name(&c.declared, &c.ty)));
        described(&mut lines, &c.description);
    }
    if lines.is_empty() {
        lines.push(format!("no command, event or channel is called {name} (try `cmds {name}`)"));
    }
    lines
}

pub const HELP: &str =
    "  cmd <name> [argument ...]       send a command; arguments in order, or all as <parameter>=<value>
  raw-uplink <hexadecimal bytes>  send bytes as one packet
  cmds|events|channels [pattern]  list the dictionary (also: dict commands|events|channels [pattern])
  help [name]                     this text, or one command, event or channel
  mute events|channels|<pattern>  stop printing a stream, or the names that match
  unmute events|channels|<pattern>
  subscribe <pattern>             print only the names that match a subscription
  unsubscribe <pattern>
  filters                         list the mutes and subscriptions
  clear-filters                   print everything again
  quit                            leave (also: exit, Ctrl-D)
Patterns: * is any text, ? one character (mute Ref.systemResources.CPU_*). In a list, a pattern
without * or ? is looked for anywhere in the name. Quote an argument that holds spaces. Outside
quotes and between \" \", a \\ keeps the next character and is not sent: write \\\\ for one \\, or
put the argument between ' '. Tab completes.";

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::serde_json::json;

    #[test]
    fn a_pasted_line_break_or_tab_is_a_space() {
        let put: String = "a\rb\nc\td\x1b\u{202e}\\é".chars().filter_map(pasted).collect();
        assert_eq!(put, "a b c d\\é");
    }

    #[test]
    fn what_a_terminal_would_obey_is_shown_not_written() {
        assert_eq!(
            visible("hi\u{1b}]0;T\u{7}\u{1b}[2J\r\n\t\u{7f}\u{9b}"),
            "hi\\x1b]0;T\\x07\\x1b[2J\\r\\n\\t\\x7f\\u{9b}"
        );
        assert_eq!(visible("a\\x1b é漢🚀"), "a\\\\x1b é漢🚀");
        // Each of the 19 code points of the rule, and what is beside the ranges.
        let hidden = "\u{2028}\u{2029}\u{061c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\
                      \u{2066}\u{2067}\u{2068}\u{2069}\u{200b}\u{200c}\u{200d}\u{2060}\u{feff}";
        let shown: String = hidden.chars().map(|c| format!("\\u{{{:x}}}", u32::from(c))).collect();
        assert_eq!(hidden.chars().count(), 19);
        assert_eq!(visible(hidden), shown);
        assert_eq!(&shown[..16], "\\u{2028}\\u{2029}");
        let beside = "\u{2027}\u{202f}\u{2065}\u{206a}\u{200a}\u{2061}\u{061b}";
        assert_eq!(visible(beside), beside);
        assert_eq!(visible("\0\u{8}\u{80}\u{85}\u{9f}\u{a0}"), "\\x00\\x08\\u{80}\\u{85}\\u{9f}\u{a0}");
        assert!(typed('\\') && typed('é') && typed('漢') && !typed('\u{7}') && !typed('\u{202e}') && !typed('\u{9b}'));
        let record =
            json!({"body": {"severity": "ACTIVITY_HI", "name": "A.b\u{1b}[2J", "display_text": "x\u{1b}]0;T\u{7}\\"}});
        assert!(
            event(&record, false).ends_with("EVENT ACTIVITY_HI A.b\\x1b[2J: x\\x1b]0;T\\x07\\\\"),
            "{}",
            event(&record, false)
        );
        // With colour, the only escape sequences are those of the severity.
        let coloured = event(&record, true);
        assert_eq!(coloured.matches('\u{1b}').count(), 2, "{coloured:?}");
        assert!(coloured.contains("\u{1b}[36mACTIVITY_HI\u{1b}[0m A.b\\x1b[2J"), "{coloured:?}");
    }

    fn dictionary() -> Dictionary {
        let u32 = json!({"name": "U32", "kind": "integer", "size": 32, "signed": false});
        let written = json!({
            "typeDefinitions": [],
            "commands": [
                {"name": "B.c.SET", "opcode": 17, "annotation": "Set it", "formalParams": [
                    {"name": "count", "type": u32, "annotation": "How many"},
                    {"name": "label", "type": {"name": "string", "kind": "string", "size": 40}}]},
                {"name": "A.c.NO_OP", "opcode": 16, "formalParams": []}],
            "events": [{"name": "A.c.Done", "id": 2, "severity": "ACTIVITY_HI", "format": "Done {}",
                "formalParams": [{"name": "count", "type": u32}]}],
            "telemetryChannels": [{"name": "A.c.Count", "id": 3, "type": u32}],
        });
        Dictionary::parse("test", &written.to_string()).unwrap()
    }

    #[test]
    fn lists_are_sorted_and_filtered() {
        let d = dictionary();
        assert_eq!(
            definitions(&d, List::Commands, None),
            ["A.c.NO_OP (0x10) ()", "B.c.SET (0x11) (count: U32, label: string[40])"]
        );
        assert_eq!(definitions(&d, List::Commands, Some("set")), ["B.c.SET (0x11) (count: U32, label: string[40])"]);
        assert_eq!(definitions(&d, List::Events, Some("A.*")), ["A.c.Done (0x2) ACTIVITY_HI"]);
        assert_eq!(definitions(&d, List::Channels, None), ["A.c.Count (0x3) U32"]);
        assert!(definitions(&d, List::Channels, Some("zz")).is_empty());
    }

    #[test]
    fn help_of_a_name() {
        let d = dictionary();
        assert_eq!(
            help(&d, "B.c.SET"),
            [
                "command B.c.SET, opcode 17 (0x11)",
                "  count: U32  How many",
                "  label: string[40]",
                "usage: cmd B.c.SET <count> <label>",
                "  Set it"
            ]
        );
        assert_eq!(help(&d, "A.c.Done")[0], "event A.c.Done, id 2 (0x2), severity ACTIVITY_HI");
        assert_eq!(help(&d, "A.c.Count"), ["channel A.c.Count, id 3 (0x3), type U32"]);
        assert!(help(&d, "A.c.None")[0].starts_with("no command, event or channel"));
        assert_eq!(command_parameters(&d, "B.c.SET").unwrap(), ["count", "label"]);
        assert!(command_parameters(&d, "A.c.Done").is_none());
    }

    #[test]
    fn records_are_one_line() {
        let time = json!({"base": 2, "context": 0, "seconds": 0, "microseconds": 5});
        let record = json!({"flight_time": time, "body": {"name": "A.c.Done", "severity": "ACTIVITY_HI", "display_text": "Done 1"}});
        assert_eq!(event(&record, false), "1970-01-01T00:00:00.000005 EVENT ACTIVITY_HI A.c.Done: Done 1");
        assert!(event(&record, true).contains("\x1b[36mACTIVITY_HI\x1b[0m"));
        let record = json!({"flight_time": time, "body": {"name": "A.c.Count", "display_text": "7"}});
        assert_eq!(channel(&record), "1970-01-01T00:00:00.000005 CHAN  A.c.Count = 7");
        let record = json!({"ground_time": "T", "raw": "AAABAAAA",
            "body": {"name": "A.c.NO_OP", "opcode": 16, "args": {}, "client": "x", "outcome": "sent"}});
        assert_eq!(command(&record), "T CMD   A.c.NO_OP {} by x: sent, opcode 16, packet 000001000000");
        let record = json!({"ground_time": "T", "raw": "",
            "body": {"name": "A.c.NO_OP", "args": ["1"], "client": "x", "outcome": "rejected", "reason": "takes 0"}});
        assert_eq!(command(&record), "T CMD   A.c.NO_OP [\"1\"] by x: rejected: takes 0");
    }
}
