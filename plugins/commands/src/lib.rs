//! F Prime commands: the encoder of request kind `command` (records of kind `command`)
//! and the routes that send a command and list the command definitions.

use base64::Engine;
use groundkit_core::axum::extract::{Query, State};
use groundkit_core::axum::http::HeaderMap;
use groundkit_core::axum::routing::{get, post};
use groundkit_core::axum::{Json, Router};
use groundkit_core::dictionary::Type;
use groundkit_core::kinds::{self, CommandBody};
use groundkit_core::serde_json::{json, Value};
use groundkit_core::UiBundle;
use groundkit_core::{
    ApiError, Context, Dictionary, Encoded, Encoder, FieldSpec, FieldType, KindSpec, Manifest, PacketType, Plugin,
    Registry, Result, Routes, ValidationError, SEND_WITHIN,
};
use std::sync::Arc;
use std::time::Duration;

pub const KIND: &str = kinds::COMMAND;
/// The request kind of the uplink service (docs/architecture.md, "Sending").
pub const REQUEST: &str = "command";

/// The tab module, embedded in the binary.
const UI_FILES: &[(&str, &[u8])] = &[("commands.js", include_bytes!("../ui/commands.js"))];

pub struct CommandsPlugin;

impl Plugin for CommandsPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "commands", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec {
            fields: &[
                FieldSpec { name: "name", pointer: "/name", ty: FieldType::Text },
                FieldSpec { name: "outcome", pointer: "/outcome", ty: FieldType::Text },
            ],
            text_fields: &["/name"],
            has_entities: true,
            ..KindSpec::new(KIND, "A command send, accepted or not; id is the opcode")
        })?;
        reg.add_encoder(REQUEST, Arc::new(|_| Ok(Box::new(CommandEncoder))))?;
        reg.add_tab(UiBundle {
            tab_id: "commands",
            title: Some("Commanding"),
            order: 10,
            module: "commands.js",
            files: UI_FILES,
        })?;
        reg.add_routes(Routes {
            prefix: "commands",
            router: Router::new().route("/", post(send)).route("/definitions", get(definitions)),
        })?;
        reg.add_query(groundkit_core::axum::http::Method::POST, "/commands", &["dry_run", "deadline"])
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SendOptions {
    /// Validate and encode only (LNK-21).
    #[serde(default)]
    dry_run: bool,
    /// Seconds from the request within which the command is written to the link or dropped (LNK-25).
    deadline: Option<f64>,
}

/// `POST /api/v1/commands`: body `{"name": ..., "args": [...]}`; `args` may also be an
/// object of argument names. Answers 200 with the record's `seq` and `entity`.
/// Any other member of the body is refused: one ignored would send what was not asked for.
async fn send(
    State(ctx): State<Context>,
    Query(options): Query<SendOptions>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if let Some(member) = request.as_object().and_then(|o| o.keys().find(|k| !matches!(k.as_str(), "name" | "args"))) {
        let hint = if member == "dry_run" { ": a dry run is asked for in the query, ?dry_run=true" } else { "" };
        return Err(ApiError::bad_request(format!(
            "\"{member}\" is not a member of the body, which has \"name\" and \"args\"{hint}; nothing was sent"
        )));
    }
    let within = match options.deadline {
        None => SEND_WITHIN,
        Some(seconds) if seconds > 0.0 && seconds <= SEND_WITHIN.as_secs_f64() => Duration::from_secs_f64(seconds),
        Some(_) => {
            let most = SEND_WITHIN.as_secs();
            return Err(ApiError::bad_request(format!("deadline is a number of seconds above 0 and at most {most}")));
        }
    };
    if options.dry_run {
        let encoded = ctx.uplink.dry_run(REQUEST, &request)?;
        let packet = base64::engine::general_purpose::STANDARD.encode(&encoded.packet);
        return Ok(Json(json!({"dry_run": true, "packet": packet, "command": encoded.body})));
    }
    let client = headers.get("x-groundkit-client").and_then(|v| v.to_str().ok()).unwrap_or("api");
    let sent = ctx.uplink.send_within(REQUEST, &request, client, within).await?;
    Ok(Json(json!({"seq": sent.seq.to_string(), "entity": sent.entity})))
}

/// The commands the dictionary defines.
async fn definitions(State(ctx): State<Context>) -> Json<Value> {
    let commands = ctx.dictionary.commands.iter().map(|c| {
        let args: Vec<&str> = c.params.iter().map(|p| p.name.as_str()).collect();
        json!({"name": c.name, "opcode": c.opcode, "args": args})
    });
    Json(commands.collect())
}

pub struct CommandEncoder;

impl Encoder for CommandEncoder {
    fn request_kind(&self) -> &'static str {
        REQUEST
    }

    fn record_kind(&self) -> &'static str {
        KIND
    }

    /// Packet: packet type, opcode, arguments in declaration order.
    fn encode(&self, request: &Value, dict: &Dictionary) -> Result<Encoded, ValidationError> {
        let name = request["name"].as_str().ok_or_else(|| ValidationError("\"name\" is missing".into()))?;
        let command = dict.encode_command(name, &request["args"]).map_err(|e| ValidationError(e.0))?;
        let mut packet = Vec::new();
        let descriptor = dict.config_type("FwPacketDescriptorType", Type::U16);
        dict.encode(&descriptor, &json!(PacketType::COMMAND.in_dictionary(dict).0), &mut packet)
            .map_err(|e| ValidationError(format!("packet type: {}", e.0)))?;
        packet.extend_from_slice(&command.bytes);
        Ok(Encoded {
            packet: packet.into(),
            id: Some(command.opcode),
            body: kinds::write(&CommandBody {
                name: name.into(),
                opcode: command.opcode,
                args: command.args.into(),
                ..Default::default()
            }),
            meta: Default::default(),
        })
    }
}
