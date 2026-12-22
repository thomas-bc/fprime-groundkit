//! F Prime events: the decoder of event packets (kind `fprime.event`) and the route that
//! lists the event definitions of the dictionary.

use groundkit_core::axum::extract::State;
use groundkit_core::axum::routing::get;
use groundkit_core::axum::{Json, Router};
use groundkit_core::dictionary::Reader;
use groundkit_core::kinds::{self, EventBody};
use groundkit_core::serde_json::{json, Map, Value};
use groundkit_core::UiBundle;
use groundkit_core::{
    Context, DecodeError, Decoder, Dictionary, FieldSpec, FieldType, FlightTime, KindSpec, Manifest, NewRecord,
    PacketMatch, PacketMeta, PacketType, Plugin, Registry, Result, Routes,
};
use std::sync::Arc;

pub const KIND: &str = kinds::EVENT;

/// The tab module, embedded in the binary.
const UI_FILES: &[(&str, &[u8])] = &[("events.js", include_bytes!("../ui/events.js"))];

pub struct EventsPlugin;

impl Plugin for EventsPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "events", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec {
            fields: &[
                FieldSpec { name: "name", pointer: "/name", ty: FieldType::Text },
                FieldSpec { name: "severity", pointer: "/severity", ty: FieldType::Text },
            ],
            text_fields: &["/name", "/display_text"],
            ..KindSpec::new(
                KIND,
                "An F Prime event; id is the event identifier; raw is identifier, time tag, arguments",
            )
        })?;
        reg.add_decoder(Arc::new(|_| Ok(Box::new(EventDecoder))))?;
        reg.add_tab(UiBundle {
            tab_id: "events",
            title: Some("Events"),
            order: 20,
            module: "events.js",
            files: UI_FILES,
        })?;
        reg.add_routes(Routes { prefix: "events", router: Router::new().route("/definitions", get(definitions)) })
    }
}

/// The events the dictionary defines.
async fn definitions(State(ctx): State<Context>) -> Json<Value> {
    let events = ctx.dictionary.events.iter().map(|e| {
        let args: Vec<&str> = e.params.iter().map(|p| p.name.as_str()).collect();
        json!({"id": e.id, "name": e.name, "severity": e.severity, "format": e.format, "args": args})
    });
    Json(events.collect())
}

pub struct EventDecoder;

impl Decoder for EventDecoder {
    fn matches(&self) -> PacketMatch {
        PacketMatch { packet_type: Some(PacketType::EVENT), meta: vec![] }
    }

    /// Packet: packet type, then per event: identifier, time tag, arguments in declaration order.
    fn decode(&self, packet: &[u8], _: &PacketMeta, dict: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        let error = |e: groundkit_core::dictionary::TypeError| DecodeError(e.0);
        let bits = |name: &str, default| match dict.types.get(name) {
            Some(groundkit_core::dictionary::Type::Int { bits, .. }) => *bits,
            _ => default,
        };
        let mut r = Reader::new(packet);
        r.uint(bits("FwPacketDescriptorType", 16)).map_err(error)?;
        // A packet may hold several events one after the other.
        let mut records = Vec::new();
        while records.is_empty() || r.remaining() > 0 {
            let start = packet.len() - r.remaining();
            let header = (|| {
                let id = r.uint(bits("FwEventIdType", 32)).map_err(error)?;
                let time = dict.decode_time(&mut r).map_err(error)?;
                // The identifiers of a dictionary are at most 32 bits.
                let event = u32::try_from(id).ok().and_then(|id| dict.event(id));
                let event = event.ok_or_else(|| DecodeError(format!("event {id} is not in the dictionary")))?;
                let mut args = Map::new();
                for param in &event.params {
                    let value = dict
                        .decode(&param.ty, &mut r)
                        .map_err(|e| DecodeError(format!("event {} argument {}: {}", event.name, param.name, e.0)))?;
                    args.insert(param.name.clone(), value);
                }
                Ok((event.id, time, event, args))
            })();
            let (id, time, event, args) = match header {
                Ok(item) => item,
                // The events before the malformed one are kept.
                Err(e) => return groundkit_core::keep_decoded(records, &packet[start..], e),
            };
            let values: Vec<_> = event.params.iter().map(|p| (&p.ty, &args[&p.name])).collect();
            let display_text = dict.format(&event.format, &values);
            records.push(NewRecord {
                id: Some(id),
                // The event's own bytes: event identifier, time tag, arguments.
                raw: groundkit_core::bytes::Bytes::copy_from_slice(&packet[start..packet.len() - r.remaining()]),
                flight_time: Some(FlightTime {
                    base: time.base,
                    context: time.context,
                    seconds: time.seconds,
                    microseconds: time.microseconds,
                }),
                ..NewRecord::new(
                    KIND,
                    kinds::write(&EventBody {
                        name: event.name.clone(),
                        severity: event.severity.clone(),
                        args: args.into(),
                        display_text,
                    }),
                )
            });
        }
        Ok(records)
    }
}
