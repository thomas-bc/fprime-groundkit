//! What is printed: received events and channel samples, and the definitions of the dictionary. A text
//! line for a person; with `--json` the record of the API, or the definition of the dictionary, on one line.

use groundkit_core::clap::ArgMatches;
use groundkit_core::kinds::{self, ChannelBody, EventBody};
use groundkit_core::serde_json::Value;
use groundkit_core::Dictionary;
use std::collections::HashMap;

/// One printed item.
pub struct Item {
    pub id: u64,
    pub name: String,
    /// As decoded: what `--search` reads.
    text: String,
    /// What is printed: `text` with its control characters written out (`groundkit_core::visible`).
    shown: String,
    json: String,
}

/// JSON on one line for a terminal: what is not ASCII is escaped, so that no character of the data ends the line.
fn dumps(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        match c.is_ascii() {
            true => out.push(c),
            false => c.encode_utf16(&mut [0; 2]).iter().for_each(|unit| out.push_str(&format!("\\u{unit:04x}"))),
        }
    }
    out
}

impl Item {
    /// An item of one line.
    fn new(id: u64, name: String, text: String, json: String) -> Item {
        let shown = groundkit_core::visible(&text).into_owned();
        Item { id, name, text, shown, json }
    }

    /// What `--search` reads: the JSON, or the text as decoded, before its control characters are written out.
    pub fn line(&self, json: bool) -> String {
        if json {
            self.json.clone()
        } else {
            self.text.clone()
        }
    }

    /// What is printed: the JSON as it is, the text with its control characters written out.
    pub fn printed(&self, json: bool) -> &str {
        if json {
            &self.json
        } else {
            &self.shown
        }
    }

    /// The name without its last part: `CdhCore.cmdDisp` of `CdhCore.cmdDisp.CMD_NO_OP`.
    fn component(&self) -> &str {
        self.name.rsplit_once('.').map_or("", |(component, _)| component)
    }

    /// A record of kind `fprime.event` or `fprime.channel`.
    pub fn from_record(record: &Value) -> Item {
        let id = record["id"].as_u64().unwrap_or(0);
        if record["kind"] == kinds::EVENT {
            let name = kinds::read::<EventBody>(&record["body"]).name;
            return Item::new(id, name, groundkit_core::event_line(record), dumps(record));
        }
        let body: ChannelBody = kinds::read(&record["body"]);
        let (time, raw) = groundkit_core::flight_time_text(&record["flight_time"]);
        let line = format!("{time}: {} ({id}) {raw} {}", body.name, body.display_text);
        Item::new(id, body.name, line, dumps(record))
    }
}

fn sorted(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by_key(|item| item.id);
    items
}

#[cfg(test)]
thread_local! {
    /// How many definitions of the dictionary file were read to find those printed.
    static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read() {
    #[cfg(test)]
    READ.set(READ.get() + 1);
}

/// The definitions under `key` as the dictionary file has them, by name: what `--json` prints. Of two with
/// one name, the first.
fn written<'a>(dictionary: &'a Dictionary, key: &str) -> HashMap<&'a str, &'a Value> {
    let mut written = HashMap::new();
    for definition in dictionary.json[key].as_array().into_iter().flatten().inspect(|_| read()) {
        if let Some(name) = definition["name"].as_str() {
            written.entry(name).or_insert(definition);
        }
    }
    written
}

/// The event definitions of a dictionary, sorted by identifier: name, identifier, severity and description;
/// in JSON, the definition as the dictionary has it.
pub fn events(dictionary: &Dictionary) -> Vec<Item> {
    let written = written(dictionary, "events");
    let events = dictionary.events.iter().map(|e| {
        let line = format!("{} ({}) {} : {}", e.name, e.id, e.severity, e.description);
        Item::new(
            e.id.into(),
            e.name.clone(),
            line,
            dumps(written.get(e.name.as_str()).copied().unwrap_or(&Value::Null)),
        )
    });
    sorted(events.collect())
}

/// The channel definitions of a dictionary, sorted by identifier.
pub fn channels(dictionary: &Dictionary) -> Vec<Item> {
    let written = written(dictionary, "telemetryChannels");
    let channels = dictionary.channels.iter().map(|c| {
        let json = dumps(written.get(c.name.as_str()).copied().unwrap_or(&Value::Null));
        Item::new(c.id.into(), c.name.clone(), format!("{} ({}) : {}", c.name, c.id, c.description), json)
    });
    sorted(channels.collect())
}

/// The command definitions of a dictionary, sorted by opcode: name, opcode, description and arguments;
/// in JSON, the definition as the dictionary has it.
pub fn commands(dictionary: &Dictionary) -> Vec<Item> {
    let written = written(dictionary, "commands");
    let commands = dictionary.commands.iter().map(|c| {
        let json = written.get(c.name.as_str()).copied().unwrap_or(&Value::Null);
        let (name, opcode) = (c.name.clone(), c.opcode);
        let mut lines = format!("{name} ({opcode}) | Takes {} arguments.\n", c.params.len());
        // The same lines with the texts of the dictionary made visible, each on its line.
        let v = groundkit_core::visible;
        let mut shown = format!("{} ({opcode}) | Takes {} arguments.\n", v(&name), c.params.len());
        if !c.description.is_empty() {
            lines += &format!("Description: {}\n", c.description);
            shown += &format!("Description: {}\n", v(&c.description));
        }
        for p in &c.params {
            let description = if p.description.is_empty() { "--no description--" } else { &p.description };
            lines += &format!("\t{} ({}): {description}\n", p.name, p.declared);
            shown += &format!("\t{} ({}): {}\n", v(&p.name), v(&p.declared), v(description));
        }
        Item { id: opcode.into(), text: lines, shown, json: dumps(json), name }
    });
    sorted(commands.collect())
}

/// The three command names closest to `name`: those whose ratio to it is at least 0.6, best first. Before
/// them, the one command `name` is the end of, when there is one only (`cmdSeq.CS_RUN` for `Ref.cmdSeq.CS_RUN`).
pub fn similar(name: &str, commands: &[Item]) -> Vec<String> {
    let ending = format!(".{name}");
    let mut ends = commands.iter().filter(|c| c.name.ends_with(&ending));
    let whole = ends.next().filter(|_| ends.next().is_none()).map(|c| c.name.clone());
    let wanted: Vec<char> = name.chars().collect();
    let mut scored: Vec<(f64, &str)> = commands
        .iter()
        .map(|c| (ratio(&c.name.chars().collect::<Vec<_>>(), &wanted), c.name.as_str()))
        .filter(|(ratio, _)| *ratio >= 0.6)
        .collect();
    scored.sort_by(|x, y| y.0.total_cmp(&x.0).then(y.1.cmp(x.1)));
    let close = scored.into_iter().map(|(_, name)| name.to_string()).filter(|name| Some(name) != whole.as_ref());
    whole.iter().cloned().chain(close).take(3).collect()
}

/// How alike two texts are, from 0 to 1: twice the characters of their common blocks over their lengths.
fn ratio(a: &[char], b: &[char]) -> f64 {
    fn matched(a: &[char], b: &[char]) -> usize {
        // The longest common block, the first in `a` then in `b`; then the same on each side of it.
        let (mut best_i, mut best_j, mut best) = (0, 0, 0);
        let mut lengths = vec![0usize; b.len() + 1];
        for (i, x) in a.iter().enumerate() {
            let mut next = vec![0usize; b.len() + 1];
            for (j, y) in b.iter().enumerate() {
                if x == y {
                    let length = lengths[j] + 1;
                    next[j + 1] = length;
                    if length > best {
                        (best_i, best_j, best) = (i + 1 - length, j + 1 - length, length);
                    }
                }
            }
            lengths = next;
        }
        if best == 0 {
            return 0;
        }
        best + matched(&a[..best_i], &b[..best_j]) + matched(&a[best_i + best..], &b[best_j + best..])
    }
    match a.len() + b.len() {
        0 => 1.0,
        total => 2.0 * matched(a, b) as f64 / total as f64,
    }
}

/// The filters: identifiers, components, and a string searched in the
/// line as it is printed. An item passes when it passes each filter that is given.
#[derive(Default)]
pub struct Filter {
    pub ids: Vec<i128>,
    pub components: Vec<String>,
    pub search: Option<String>,
}

impl Filter {
    pub fn from(args: &ArgMatches) -> Filter {
        Filter {
            ids: args.get_many::<u32>("ids").map(|ids| ids.map(|id| i128::from(*id)).collect()).unwrap_or_default(),
            components: args.get_many::<String>("components").map(|c| c.cloned().collect()).unwrap_or_default(),
            search: args.get_one::<String>("search").cloned(),
        }
    }

    pub fn accepts(&self, item: &Item, json: bool) -> bool {
        (self.ids.is_empty() || self.ids.contains(&i128::from(item.id)))
            && (self.components.is_empty() || self.components.iter().any(|c| c == item.component()))
            && self.search.as_ref().is_none_or(|s| item.line(json).contains(s.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::serde_json::json;

    fn written() -> Value {
        let u8 = json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
        json!({
            "typeDefinitions": [{"kind": "alias", "qualifiedName": "a.Mode", "type": u8, "underlyingType": u8}],
            "events": [
                {"name": "a.b.Second", "severity": "WARNING_HI", "id": 2, "format": "x {}", "annotation": "Second event",
                 "formalParams": [{"name": "x", "type": u8}]},
                {"name": "a.c.First", "severity": "ACTIVITY_LO", "id": 1, "format": "y", "formalParams": []},
            ],
            "telemetryChannels": [{"name": "a.b.Count", "id": 7, "annotation": "A count", "type": u8}],
            "commands": [
                {"name": "a.b.GO", "opcode": 16, "annotation": "Go", "formalParams": [
                    {"name": "speed", "type": u8, "annotation": "How fast"},
                    {"name": "mode", "type": {"name": "a.Mode", "kind": "qualifiedIdentifier"}},
                ]},
                {"name": "a.b.STOP", "opcode": 3, "formalParams": []},
            ],
        })
    }

    fn dictionary() -> Dictionary {
        Dictionary::parse("test", &written().to_string()).unwrap()
    }

    #[test]
    fn a_received_event_is_a_line_or_its_record() {
        let record = json!({
            "seq": "4", "kind": "fprime.event", "id": 16777217,
            "flight_time": {"base": 2, "context": 0, "seconds": 1795275108, "microseconds": 643},
            "body": {"name": "CdhCore.cmdDisp.OpCodeCompleted", "severity": "COMMAND", "args": {"Opcode": 1},
                     "display_text": "Opcode 0x1 completed \u{2028}"},
        });
        let item = Item::from_record(&record);
        assert_eq!(
            item.line(false),
            "2026-11-21T15:31:48.000643: CdhCore.cmdDisp.OpCodeCompleted (16777217) (2(0)-1795275108:643) COMMAND : Opcode 0x1 completed \u{2028}"
        );
        // The JSON is the record, in ASCII.
        assert!(item.line(true).is_ascii() && item.line(true).contains("\\u2028"));
        assert_eq!(groundkit_core::serde_json::from_str::<Value>(&item.line(true)).unwrap(), record);
    }

    #[test]
    fn a_received_channel_sample_is_a_line_or_its_record() {
        let record = json!({"seq": "5", "kind": "fprime.channel", "id": 7,
            "body": {"name": "a.b.Count", "value": "18446744073709551615", "display_text": "9 m"},
            "flight_time": {"base": 1, "context": 3, "seconds": 12, "microseconds": 5}});
        let item = Item::from_record(&record);
        assert_eq!(item.line(false), "TB_PROC_TIME: 12.000005s, context=3: a.b.Count (7) (1(3)-12:5) 9 m");
        assert_eq!(groundkit_core::serde_json::from_str::<Value>(&item.line(true)).unwrap(), record);
    }

    #[test]
    fn definitions_are_sorted_by_identifier() {
        let events = events(&dictionary());
        assert_eq!(events.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(events[1].line(false), "a.b.Second (2) WARNING_HI : Second event");
        assert_eq!(channels(&dictionary())[0].line(false), "a.b.Count (7) : A count");
        let commands = commands(&dictionary());
        assert_eq!(commands[0].name, "a.b.STOP");
        assert_eq!(
            commands[1].line(false),
            "a.b.GO (16) | Takes 2 arguments.\nDescription: Go\n\tspeed (U8): How fast\n\tmode (a.Mode): --no description--\n"
        );
        assert_eq!(
            groundkit_core::serde_json::from_str::<Value>(&commands[1].line(true)).unwrap(),
            written()["commands"][0]
        );
    }

    #[test]
    fn filters_combine() {
        let events = events(&dictionary());
        let accepted =
            |filter: Filter| events.iter().filter(|e| filter.accepts(e, false)).map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(accepted(Filter::default()), [1, 2]);
        assert_eq!(accepted(Filter { ids: vec![2, 9], ..Default::default() }), [2]);
        assert_eq!(accepted(Filter { components: vec!["a.c".into()], ..Default::default() }), [1]);
        assert_eq!(accepted(Filter { components: vec!["a".into()], ..Default::default() }), [0u64; 0]);
        assert_eq!(accepted(Filter { search: Some("WARNING".into()), ..Default::default() }), [2]);
        assert_eq!(accepted(Filter { ids: vec![1], search: Some("WARNING".into()), ..Default::default() }), [0u64; 0]);
    }

    #[test]
    fn close_command_names_are_suggested() {
        let commands = commands(&dictionary());
        assert_eq!(similar("a.b.STOPP", &commands), ["a.b.STOP", "a.b.GO"]);
        assert!(similar("unrelated.name.entirely", &commands).is_empty());
        // The one command the name is the end of comes first, however far its ratio.
        assert_eq!(similar("GO", &commands), ["a.b.GO"]);
        assert_eq!(similar("b.STOP", &commands), ["a.b.STOP"]);
    }

    /// Each definition was looked for from the start of the file: 30,000 commands took `fprime-gk commands`
    /// and a `command-send` of an unknown name 24 s.
    #[test]
    fn listing_reads_each_definition_of_the_file_once() {
        const COUNT: usize = 2000;
        let u8 = json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
        let named = |i: usize| format!("a.b.N{i}");
        let written = json!({
            "typeDefinitions": [],
            "events": (0..COUNT).map(|i| json!({"name": named(i), "severity": "ACTIVITY_LO", "id": i, "format": "y",
                "formalParams": []})).collect::<Vec<_>>(),
            "telemetryChannels": (0..COUNT).map(|i| json!({"name": named(i), "id": i, "type": u8})).collect::<Vec<_>>(),
            "commands": (0..COUNT).map(|i| json!({"name": named(i), "opcode": i, "formalParams": []})).collect::<Vec<_>>(),
        });
        let dictionary = Dictionary::parse("test", &written.to_string()).unwrap();
        type Listing = fn(&Dictionary) -> Vec<Item>;
        let listings: [(&str, Listing); 3] =
            [("events", events), ("telemetryChannels", channels), ("commands", commands)];
        for (key, listing) in listings {
            READ.set(0);
            let items = listing(&dictionary);
            assert_eq!(READ.get(), COUNT, "{key}");
            // Each item still has the definition of its own name.
            assert_eq!(items.len(), COUNT);
            for (i, item) in items.iter().enumerate() {
                let printed: Value = groundkit_core::serde_json::from_str(&item.line(true)).unwrap();
                assert_eq!(printed, written[key][i], "{key}");
            }
        }
    }
}
