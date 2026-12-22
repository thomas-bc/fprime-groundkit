//! The stock F Prime record kinds and their bodies: the contract between the plugin that publishes a kind
//! and the plugins that read it. `Record.body` stays JSON; these structs are how that JSON is written and read.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const EVENT: &str = "fprime.event";
pub const CHANNEL: &str = "fprime.channel";
pub const COMMAND: &str = "fprime.command";

/// Body of an `fprime.event` record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventBody {
    pub name: String,
    pub severity: String,
    /// The arguments by name.
    pub args: Value,
    pub display_text: String,
}

/// Body of an `fprime.channel` record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelBody {
    pub name: String,
    pub value: Value,
    pub display_text: String,
    /// The members of an array or a struct without a format string, each leaf as text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_members: Option<Value>,
}

/// Body of an `fprime.command` record: the command, then what the uplink adds about its sending.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandBody {
    pub name: String,
    pub opcode: u32,
    pub args: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// `sent`, `rejected` or `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The JSON of a body.
pub fn write(body: &impl Serialize) -> Value {
    serde_json::to_value(body).expect("a record body is JSON")
}

/// The body in `value`; a field that is missing has its default, a body of another shape is all defaults.
pub fn read<T: DeserializeOwned + Default>(value: &Value) -> T {
    T::deserialize(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bodies_are_written_as_the_record_json() {
        let event = EventBody {
            name: "a.b.E".into(),
            severity: "ACTIVITY_HI".into(),
            args: json!({"x": 1}),
            display_text: "x is 1".into(),
        };
        let json = json!({"name": "a.b.E", "severity": "ACTIVITY_HI", "args": {"x": 1}, "display_text": "x is 1"});
        assert_eq!(write(&event), json);
        assert_eq!(read::<EventBody>(&json), event);

        let channel =
            ChannelBody { name: "a.b.C".into(), value: json!(2), display_text: "2".into(), ..Default::default() };
        assert_eq!(write(&channel), json!({"name": "a.b.C", "value": 2, "display_text": "2"}));
        let members = ChannelBody { display_members: Some(json!(["1"])), ..channel };
        assert_eq!(write(&members)["display_members"], json!(["1"]));

        let command = CommandBody { name: "a.b.NO_OP".into(), opcode: 7, args: json!([]), ..Default::default() };
        assert_eq!(write(&command), json!({"name": "a.b.NO_OP", "opcode": 7, "args": []}));
    }

    #[test]
    fn a_body_is_read_leniently() {
        let sent = json!({"name": "a.b.NO_OP", "opcode": 7, "args": [], "client": "me", "outcome": "sent", "link_bytes": "AA=="});
        let command: CommandBody = read(&sent);
        assert_eq!(
            (command.opcode, command.client.as_deref(), command.outcome.as_deref()),
            (7, Some("me"), Some("sent"))
        );
        assert_eq!(read::<EventBody>(&json!({"name": "E"})).name, "E");
        assert_eq!(read::<EventBody>(&json!("text")), EventBody::default());
    }
}
