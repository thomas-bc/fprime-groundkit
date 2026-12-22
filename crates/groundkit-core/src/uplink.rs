use crate::{Encoded, Encoder, Link, LinkError, NewRecord, PacketMeta, Records, KIND_RAW_SENT};
use base64::Engine;
use groundkit_dictionary::Dictionary;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a request of `Uplink::send` waits for the link before it is dropped (LNK-25).
pub const SEND_WITHIN: Duration = Duration::from_secs(10);

/// What a refusal says of a GDS that serves a stored run, before what was refused.
pub const READ_ONLY: &str = "this GDS replays a stored run (--replay or --read-only) and has no link";

/// Why a send did not happen. The HTTP status of each case is in docs/api.md, "Errors".
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum SendError {
    /// No encoder is registered for the request kind (404).
    #[error("unknown request kind \"{0}\"")]
    UnknownKind(String),
    /// The request failed validation against the dictionary (422).
    #[error("{0}")]
    Invalid(String),
    /// The link is down or disabled; nothing is queued (503, LNK-11).
    #[error("link down")]
    LinkDown,
    /// The GDS serves a stored run (`--replay`, `--read-only`): it has no link and records nothing (503, STO-12).
    #[error("{READ_ONLY}: nothing can be sent")]
    ReadOnly,
    /// The GDS is stopping; nothing is written (503).
    #[error("the GDS is stopping: nothing is sent")]
    Stopping,
    /// The write failed or timed out (502).
    #[error("{0}")]
    Failed(String),
    /// The write could not start within the deadline of the send: nothing was written (504).
    #[error("not written to the link within {} s of the request", .0.as_secs_f64())]
    NotInTime(Duration),
}

impl SendError {
    /// `outcome` of the record of the send: `rejected` when nothing was written, `failed` when the write was tried.
    fn outcome(&self) -> &'static str {
        match self {
            SendError::Failed(_) => "failed",
            SendError::UnknownKind(_)
            | SendError::Invalid(_)
            | SendError::LinkDown
            | SendError::ReadOnly
            | SendError::Stopping
            | SendError::NotInTime(_) => "rejected",
        }
    }
}

impl From<LinkError> for SendError {
    fn from(e: LinkError) -> Self {
        match e {
            LinkError::Down => SendError::LinkDown,
            LinkError::Stopping => SendError::Stopping,
            LinkError::Invalid(reason) => SendError::Invalid(reason),
            LinkError::Failed(reason) => SendError::Failed(reason),
            LinkError::Late(within) => SendError::NotInTime(within),
        }
    }
}

/// A send that reached the link.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    /// Sequence number of the record of this send.
    pub seq: u64,
    /// Per-send identifier; later records about this send carry the same entity (LNK-23).
    pub entity: String,
}

struct Inner {
    encoders: HashMap<String, Arc<dyn Encoder>>,
    dict: Arc<Dictionary>,
    link: Link,
    records: Records,
    run: u32,
    sends: AtomicU64,
}

/// The one path to the flight link: validate, send, record (docs/architecture.md, "Sending"). Cheap to clone.
#[derive(Clone)]
pub struct Uplink(Arc<Inner>);

impl Uplink {
    /// `encoders` are the built encoders (`Registry::build_encoders`).
    pub fn new(
        encoders: Vec<Arc<dyn Encoder>>,
        dict: Arc<Dictionary>,
        link: Link,
        records: Records,
        run: u32,
    ) -> Uplink {
        Uplink(Arc::new(Inner {
            encoders: encoders.into_iter().map(|e| (e.request_kind().to_string(), e)).collect(),
            dict,
            link,
            records,
            run,
            sends: AtomicU64::new(0),
        }))
    }

    /// The GDS serves a stored run: every send is refused with `SendError::ReadOnly`.
    pub fn read_only(&self) -> bool {
        self.0.records.read_only()
    }

    fn encoder(&self, request_kind: &str) -> Result<&Arc<dyn Encoder>, SendError> {
        self.0.encoders.get(request_kind).ok_or_else(|| SendError::UnknownKind(request_kind.to_string()))
    }

    /// Validate and encode only: nothing is sent or recorded (LNK-21).
    pub fn dry_run(&self, request_kind: &str, request: &Value) -> Result<Encoded, SendError> {
        self.encoder(request_kind)?.encode(request, &self.0.dict).map_err(|e| SendError::Invalid(e.0))
    }

    /// Validate, send and record one request. Every outcome but an unknown request
    /// kind is recorded, with `outcome` `sent`, `rejected` or `failed`.
    /// The deadline is `SEND_WITHIN`.
    pub async fn send(&self, request_kind: &str, request: &Value, client: &str) -> Result<Sent, SendError> {
        self.send_within(request_kind, request, client, SEND_WITHIN).await
    }

    /// As `send`, with the deadline of the caller, counted from this call: a request that could not be
    /// written to the link within it is dropped and recorded as `rejected` (LNK-25).
    pub async fn send_within(
        &self,
        request_kind: &str,
        request: &Value,
        client: &str,
        within: Duration,
    ) -> Result<Sent, SendError> {
        let asked = Instant::now();
        let kind = self.encoder(request_kind)?.record_kind();
        let entity = format!("{}-{}", self.0.run, self.0.sends.fetch_add(1, Ordering::SeqCst) + 1);
        let encoded = self.dry_run(request_kind, request);
        let (uplink, request, client) = (self.clone(), request.clone(), client.to_string());
        let record = move |encoded: Option<Encoded>, result: Result<bytes::Bytes, SendError>| {
            let mut body = match &encoded {
                Some(encoded) => encoded.body.clone(),
                // Refused before encoding: the record still names what was asked (for a command, its name and
                // its arguments as given), next to the whole request.
                None => {
                    let mut body = request.as_object().cloned().unwrap_or_default();
                    body.insert("request".into(), request.clone());
                    Value::Object(body)
                }
            };
            body["client"] = json!(client);
            match &result {
                Ok(link_bytes) => {
                    body["outcome"] = json!("sent");
                    body["link_bytes"] = json!(base64::engine::general_purpose::STANDARD.encode(link_bytes));
                }
                Err(e) => {
                    body["outcome"] = json!(e.outcome());
                    body["reason"] = json!(e.to_string());
                }
            }
            let record = NewRecord {
                id: encoded.as_ref().and_then(|e| e.id),
                entity: Some(entity.clone()),
                raw: encoded.map(|e| e.packet).unwrap_or_default(),
                ..NewRecord::new(kind, body)
            };
            let seq = uplink.0.records.publish_uplink(record).map_err(|e| SendError::Failed(e.to_string()));
            result.and(seq).map(|seq| Sent { seq, entity })
        };
        let encoded = match encoded {
            Err(e) => return record(None, Err(e)),
            Ok(encoded) => encoded,
        };
        if self.read_only() {
            return record(Some(encoded), Err(SendError::ReadOnly));
        }
        let link = self.0.link.clone();
        to_its_end(async move {
            let (packet, meta) = (encoded.packet.clone(), encoded.meta.clone());
            let record = |written: Result<_, LinkError>| record(Some(encoded), written.map_err(SendError::from));
            link.write_then(&packet, &meta, Some((asked, within)), record).await
        })
        .await
    }

    /// The largest packet the framing layers carry; `None` when they set no limit.
    pub fn max_packet(&self) -> Option<usize> {
        self.0.link.max_packet()
    }

    /// What sets `max_packet`, as the framing layers say it.
    pub fn packet_limit(&self) -> Option<String> {
        self.0.link.packet_limit()
    }

    /// Send an already encoded packet (raw send, file uplink). Every outcome is recorded
    /// as `raw.sent` with `length`, `client` and `outcome`; `raw` holds the packet only
    /// with `keep_raw`, so file content is not copied into the database. `meta` goes to
    /// the framing layers. Returns the sequence number of the record.
    pub async fn send_packet(
        &self,
        packet: &[u8],
        meta: &PacketMeta,
        client: &str,
        keep_raw: bool,
    ) -> Result<u64, SendError> {
        let (uplink, client) = (self.clone(), client.to_string());
        let (packet, meta) = (bytes::Bytes::copy_from_slice(packet), meta.clone());
        to_its_end(async move {
            let record = |result: Result<bytes::Bytes, SendError>| {
                let mut body = json!({"length": packet.len(), "client": client});
                match &result {
                    Ok(_) => body["outcome"] = json!("sent"),
                    Err(e) => {
                        body["outcome"] = json!(e.outcome());
                        body["reason"] = json!(e.to_string());
                    }
                }
                let raw = if keep_raw { packet.clone() } else { Default::default() };
                let record = NewRecord { raw, meta: meta.clone(), ..NewRecord::new(KIND_RAW_SENT, body) };
                let seq = uplink.0.records.publish_uplink(record).map_err(|e| SendError::Failed(e.to_string()));
                result.and(seq)
            };
            if uplink.read_only() {
                return record(Err(SendError::ReadOnly));
            }
            uplink.0.link.write_then(&packet, &meta, None, |written| record(written.map_err(SendError::from))).await
        })
        .await
    }
}

/// Run a write and its record in a task of their own: a caller that goes away (a client that closes its
/// connection, a time limit of the caller) leaves no part of a frame on the link and no send without a record.
async fn to_its_end<T: Send + 'static>(
    send: impl std::future::Future<Output = Result<T, SendError>> + Send + 'static,
) -> Result<T, SendError> {
    match tokio::spawn(send).await {
        Ok(sent) => sent,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(SendError::Failed(e.to_string())),
    }
}
