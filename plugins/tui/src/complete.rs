//! Tab completion from the dictionary of the GDS.

use crate::line::WORDS;
use groundkit_core::dictionary::Type;
use groundkit_core::Dictionary;

/// The names of a dictionary, sorted.
#[derive(Default)]
pub struct Names {
    /// Each command with, for each of its parameters, the values that can be completed.
    pub commands: Vec<(String, Vec<Vec<String>>)>,
    pub events: Vec<String>,
    pub channels: Vec<String>,
}

/// The constants of an enumeration type, `true` and `false` of a boolean.
fn choices(ty: &Type) -> Vec<String> {
    match ty {
        Type::Bool => vec!["true".into(), "false".into()],
        Type::Enum { constants, .. } => {
            constants.iter().map(|(name, _)| name).filter(|name| plain(name)).cloned().collect()
        }
        _ => Vec::new(),
    }
}

/// A name a terminal may be given as it is.
pub fn plain(name: &str) -> bool {
    crate::show::visible(name) == name
}

impl Names {
    /// A name that is not `plain` is left out: Tab would put it on the line being typed.
    pub fn of(dictionary: &Dictionary) -> Names {
        fn sorted<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
            let mut names: Vec<String> = names.filter(|n| plain(n)).cloned().collect();
            names.sort();
            names
        }
        let mut commands: Vec<(String, Vec<Vec<String>>)> = dictionary
            .commands
            .iter()
            .filter(|c| plain(&c.name))
            .map(|c| (c.name.clone(), c.params.iter().map(|p| choices(&p.ty)).collect()))
            .collect();
        commands.sort();
        Names {
            commands,
            events: sorted(dictionary.events.iter().map(|e| &e.name)),
            channels: sorted(dictionary.channels.iter().map(|c| &c.name)),
        }
    }

    /// What Tab offers for `line` with the cursor at byte `pos`: where the word under the cursor
    /// starts, and the texts that can replace it. A name is offered when it starts with the word,
    /// or when its last part does (`cmd CMD_NO` offers `CdhCore.cmdDisp.CMD_NO_OP`).
    pub fn complete(&self, line: &str, pos: usize) -> (usize, Vec<String>) {
        // Read as the line entered is: a quoted argument that holds spaces is one argument.
        let (before, last) = crate::line::split(&line[..pos]);
        let (start, word) = last.map_or((pos, String::new()), |(start, word, _)| (start, word));
        let word = word.as_str();
        let before: Vec<&str> = before.iter().map(String::as_str).collect();
        let fixed = |words: &[&str]| words.iter().filter(|w| w.starts_with(word)).map(|w| w.to_string()).collect();
        let named = |names: &mut dyn Iterator<Item = &String>| {
            let fits = |name: &&String| {
                name.starts_with(word) || name.rsplit('.').next().is_some_and(|last| last.starts_with(word))
            };
            names.filter(fits).cloned().collect::<Vec<_>>()
        };
        let commands = || named(&mut self.commands.iter().map(|(name, _)| name));
        let all = || named(&mut self.commands.iter().map(|(name, _)| name).chain(&self.events).chain(&self.channels));
        let found = match before.as_slice() {
            [] => fixed(WORDS),
            ["cmd"] | ["cmds"] | ["dict", "commands" | "cmds"] => commands(),
            ["cmd", name, given @ ..] => self
                .commands
                .iter()
                .find(|(command, _)| command == name)
                .and_then(|(_, parameters)| parameters.get(given.len()))
                .map_or(Vec::new(), |values| values.iter().filter(|v| v.starts_with(word)).cloned().collect()),
            ["help"] => all(),
            ["events"] | ["dict", "events"] => named(&mut self.events.iter()),
            ["channels"] | ["dict", "channels"] => named(&mut self.channels.iter()),
            ["dict"] => fixed(&["commands", "events", "channels"]),
            ["mute" | "unmute"] => {
                let mut found: Vec<String> = fixed(&["events", "channels"]);
                found.extend(named(&mut self.events.iter().chain(&self.channels)));
                found
            }
            ["subscribe" | "unsubscribe"] => named(&mut self.events.iter().chain(&self.channels)),
            _ => Vec::new(),
        };
        (start, found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::serde_json::json;

    fn names() -> Names {
        let u32 = json!({"name": "U32", "kind": "integer", "size": 32, "signed": false});
        let u8 = json!({"name": "U8", "kind": "integer", "size": 8, "signed": false});
        let choice = json!({"name": "Ref.Choice", "kind": "qualifiedIdentifier"});
        let event = |name: &str, id: u32| json!({"name": name, "id": id, "severity": "ACTIVITY_HI", "format": "", "formalParams": []});
        let channel = |name: &str, id: u32| json!({"name": name, "id": id, "type": u32});
        let written = json!({
            "typeDefinitions": [
                {"kind": "enum", "qualifiedName": "Ref.Choice", "representationType": u8, "default": "Ref.Choice.ONE",
                 "enumeratedConstants": [{"name": "ONE", "value": 0}, {"name": "TWO", "value": 1}]},
                {"kind": "alias", "qualifiedName": "Ref.Other", "type": choice, "underlyingType": choice},
            ],
            "commands": [
                {"name": "Ref.sig.SET", "opcode": 1, "formalParams": [
                    {"name": "count", "type": u32},
                    {"name": "choice", "type": {"name": "Ref.Other", "kind": "qualifiedIdentifier"}},
                    {"name": "on", "type": {"name": "bool", "kind": "bool"}},
                ]},
                {"name": "Cdh.disp.CMD_NO_OP", "opcode": 2, "formalParams": []},
                {"name": "Cdh.disp.CMD_NO_OP_STRING", "opcode": 3, "formalParams": [
                    {"name": "arg1", "type": {"name": "string", "kind": "string", "size": 40}}]},
            ],
            "events": [event("Cdh.disp.NoOpReceived", 1), event("Ref.sig.Changed", 2)],
            "telemetryChannels": [channel("Ref.sig.Count", 1), channel("Cdh.disp.Dispatched", 2)],
        });
        Names::of(&Dictionary::parse("test", &written.to_string()).unwrap())
    }

    fn complete(line: &str) -> (usize, Vec<String>) {
        names().complete(line, line.len())
    }

    #[test]
    fn the_first_word() {
        assert_eq!(complete("").1.len(), WORDS.len());
        assert_eq!(complete("c"), (0, vec!["cmd".into(), "cmds".into(), "channels".into(), "clear-filters".into()]));
        assert_eq!(complete("  mu"), (2, vec!["mute".into()]));
    }

    #[test]
    fn command_names_by_their_start_or_their_last_part() {
        assert_eq!(complete("cmd Cdh."), (4, vec!["Cdh.disp.CMD_NO_OP".into(), "Cdh.disp.CMD_NO_OP_STRING".into()]));
        assert_eq!(complete("cmd CMD_NO_OP_"), (4, vec!["Cdh.disp.CMD_NO_OP_STRING".into()]));
        assert_eq!(complete("cmd ").1.len(), 3);
        assert_eq!(complete("cmd zz").1.len(), 0);
        // The cursor inside the line: only what is before it counts.
        assert_eq!(names().complete("cmd Ref 1 2", 7), (4, vec!["Ref.sig.SET".into()]));
    }

    #[test]
    fn argument_values_of_enumerations_and_booleans() {
        assert_eq!(complete("cmd Ref.sig.SET ").1.len(), 0);
        assert_eq!(complete("cmd Ref.sig.SET 1 "), (18, vec!["ONE".into(), "TWO".into()]));
        assert_eq!(complete("cmd Ref.sig.SET 1 T"), (18, vec!["TWO".into()]));
        assert_eq!(complete("cmd Ref.sig.SET 1 TWO f"), (22, vec!["false".into()]));
        assert_eq!(complete("cmd Ref.sig.SET 1 TWO true ").1.len(), 0);
        assert_eq!(complete("cmd Unknown.NAME ").1.len(), 0);
    }

    #[test]
    fn a_quoted_argument_is_one_argument() {
        assert_eq!(complete("cmd Ref.sig.SET \"1 0\" "), (22, vec!["ONE".into(), "TWO".into()]));
        assert_eq!(complete("cmd Ref.sig.SET '1 0' T"), (22, vec!["TWO".into()]));
        assert_eq!(complete("cmd Ref.sig.SET 1\\ 0 TWO f"), (25, vec!["false".into()]));
        assert_eq!(complete("cmd Ref.sig.SET \"\" "), (19, vec!["ONE".into(), "TWO".into()]));
        // Inside a quote that is open the cursor is in an argument that holds spaces: the first here.
        assert_eq!(complete("cmd Ref.sig.SET \"1 T").1.len(), 0);
    }

    #[test]
    fn names_of_the_lists_and_the_filters() {
        assert_eq!(complete("events No"), (7, vec!["Cdh.disp.NoOpReceived".into()]));
        assert_eq!(complete("dict ch"), (5, vec!["channels".into()]));
        assert_eq!(complete("dict channels Ref"), (14, vec!["Ref.sig.Count".into()]));
        assert_eq!(complete("mute ch"), (5, vec!["channels".into()]));
        assert_eq!(complete("mute Ref"), (5, vec!["Ref.sig.Changed".into(), "Ref.sig.Count".into()]));
        assert_eq!(complete("subscribe Cdh").1.len(), 2);
        assert_eq!(complete("help Ref").1.len(), 3);
        assert_eq!(complete("filters x").1.len(), 0);
    }
}
