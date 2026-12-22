//! The core routes of `/api/v1` (docs/api.md). Values are encoded as
//! API-4 requires by `Record::to_json`.

use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query as Params, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use groundkit_core::{
    only_members, ApiError, Core, FieldFilter, Filter, Page, Query, StreamEnd, StreamItem, TimeRange, Timestamp,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

type Shared = State<Arc<Core>>;
type Pairs = Params<Vec<(String, String)>>;
type Answer = Result<Json<Value>, ApiError>;

pub fn routes(core: Arc<Core>, limits: &crate::Limits) -> Router {
    let streams = Streams {
        open: Arc::new(Semaphore::new(limits.streams)),
        send: limits.stream_send,
        alive: limits.stream_alive,
    };
    let stream = move |core, params, upgrade| stream(core, params, upgrade, streams.clone());
    let routes = [
        ("/version", get(version), NO_QUERY),
        ("/status", get(status), NO_QUERY),
        ("/dictionary", get(dictionary), &["run"]),
        ("/runs", get(runs), NO_QUERY),
        ("/kinds", get(kinds), NO_QUERY),
        ("/records", get(records), RECORD_QUERY),
        ("/records/latest", get(latest), RECORD_QUERY),
        ("/cursor", get(cursor), NO_QUERY),
        ("/stream", get(stream), &["kind", "after_seq"]),
        ("/raw", post(raw), NO_QUERY),
        ("/link", post(link), NO_QUERY),
    ];
    let router = routes.into_iter().fold(Router::new(), |router, (path, route, query)| {
        assert_eq!(query, core_query(path), "{path}: its parameters are not those of core_query");
        // `CORE_ROUTES` is what keeps a plugin from taking the prefix of a core route.
        let first = path.split('/').nth(1).unwrap_or_default();
        assert!(groundkit_core::CORE_ROUTES.contains(&first), "{path} is not in groundkit_core::CORE_ROUTES");
        router.route(path, route)
    });
    router.with_state(core)
}

const NO_QUERY: &[&str] = &[];

/// The parameters of `query`.
const RECORD_QUERY: &[&str] =
    &["kind", "id", "run", "after_seq", "before_seq", "from", "to", "text", "limit", "filter"];

/// The query parameters a core route takes, by its path under `/api/v1`.
fn core_query(path: &str) -> &'static [&'static str] {
    match path {
        "/dictionary" => &["run"],
        "/records" | "/records/latest" => RECORD_QUERY,
        "/stream" => &["kind", "after_seq"],
        _ => NO_QUERY,
    }
}

/// The parameters of `query` that are lists: the only ones a request may give more than once.
const REPEATED: &[&str] = &["kind", "id", "filter"];

/// Refuses a query parameter the route does not take before the route is called: those of `core_query`, or
/// of `Registry::add_query` for a plugin route. One given twice is refused as well, but a list of the record
/// routes. A path that is no route is left to its 404.
pub async fn known_query(
    State(core): Shared,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(matched) = request.extensions().get::<axum::extract::MatchedPath>() else {
        return next.run(request).await;
    };
    let path = matched.as_str().strip_prefix(groundkit_core::API_PATH).unwrap_or_default().trim_end_matches('/');
    // HEAD is answered by the route of GET.
    let method = match request.method() {
        &axum::http::Method::HEAD => axum::http::Method::GET,
        method => method.clone(),
    };
    let declared = core.registry.queries.iter().find(|(m, p, _)| *m == method && p == path);
    let mut takes = declared.map_or_else(|| core_query(path).to_vec(), |(_, _, names)| names.clone());
    let Ok(Params(pairs)) = Pairs::try_from_uri(request.uri()) else {
        return ApiError::bad_request("the query is not a list of name=value").into_response();
    };
    if let Some((name, _)) = pairs.iter().find(|(name, _)| !takes.contains(&name.as_str())) {
        takes.sort_unstable();
        let takes = match takes.is_empty() {
            true => "this route takes no parameter".to_string(),
            false => format!("this route takes: {}", takes.join(", ")),
        };
        return ApiError::bad_request(format!("unknown parameter \"{name}\"; {takes}")).into_response();
    }
    let lists = if matches!(path, "/records" | "/records/latest" | "/stream") { REPEATED } else { NO_QUERY };
    let mut seen = Vec::new();
    for (name, _) in pairs.iter().filter(|(name, _)| !lists.contains(&name.as_str())) {
        if seen.contains(&name) {
            return ApiError::bad_request(format!("parameter \"{name}\" is given more than once")).into_response();
        }
        seen.push(name);
    }
    next.run(request).await
}

/// The record streams open, and what bounds them (`Limits`).
#[derive(Clone)]
struct Streams {
    open: Arc<Semaphore>,
    send: std::time::Duration,
    alive: std::time::Duration,
}

async fn version(State(core): Shared) -> Json<Value> {
    let plugins = core.registry.manifests.iter();
    Json(json!({
        "api": groundkit_core::API_VERSION,
        "revision": groundkit_core::API_REVISION,
        "gds": groundkit_core::VERSION,
        "dictionary": core.dictionary.version(),
        "plugins": plugins.map(|m| json!({"name": m.name, "version": m.version})).collect::<Vec<_>>(),
    }))
}

async fn status(State(core): Shared) -> Json<Value> {
    let mut status = core.status.snapshot();
    status["run"] = json!(core.run.run);
    status["started"] = json!(core.run.started.to_iso());
    status["cursor"] = json!(core.records.cursor().to_string());
    Json(status)
}

async fn dictionary(State(core): Shared, Params(params): Pairs) -> Answer {
    // Each run is shown with the dictionary it was recorded with (STO-4, STO-5).
    let missing = |run: &str| ApiError::new(StatusCode::NOT_FOUND, "not_found", format!("no dictionary for run {run}"));
    match params.iter().find(|(key, _)| key == "run") {
        Some((_, run)) if *run != core.run.run.to_string() => {
            let number: u32 = run.parse().map_err(|_| ApiError::bad_request(format!("run={run} is not a number")))?;
            let stored = core.records.dictionary(number).await?.ok_or_else(|| missing(run))?;
            Ok(Json(serde_json::from_slice(&stored).map_err(|_| missing(run))?))
        }
        _ => Ok(Json(core.dictionary.json.clone())),
    }
}

async fn runs(State(core): Shared) -> Answer {
    let runs = core.records.runs().await?;
    Ok(Json(runs.iter().map(|r| r.to_json()).collect()))
}

async fn kinds(State(core): Shared) -> Json<Value> {
    Json(core.records.kinds().iter().map(|k| k.to_json()).collect())
}

async fn cursor(State(core): Shared) -> Json<Value> {
    Json(json!({"seq": core.records.cursor().to_string(), "run": core.run.run}))
}

/// The body of the answer for a page: `{"records": [...], "next": ...}`. Each record is written, then
/// dropped: the JSON value of one record exists at a time beside the text written so far, not a JSON
/// value of the whole page.
fn page_text(page: Page) -> Vec<u8> {
    let written = "a JSON value is written to memory";
    let mut text = Vec::from(*b"{\"records\":[");
    for (at, record) in page.records.into_iter().enumerate() {
        if at > 0 {
            text.push(b',');
        }
        serde_json::to_writer(&mut text, &record.to_json()).expect(written);
    }
    text.extend_from_slice(b"],\"next\":");
    serde_json::to_writer(&mut text, &page.next.map(|seq| seq.to_string())).expect(written);
    text.push(b'}');
    text
}

fn page(page: Page) -> Response {
    ([(axum::http::header::CONTENT_TYPE, "application/json")], page_text(page)).into_response()
}

async fn records(State(core): Shared, Params(params): Pairs) -> Result<Response, ApiError> {
    Ok(page(core.records.query(query(&params)?).await?))
}

async fn latest(State(core): Shared, Params(params): Pairs) -> Result<Response, ApiError> {
    Ok(page(core.records.latest(query(&params)?).await?))
}

/// The query of a request. Parameters: `kind` and `id` (repeatable or comma-separated),
/// `run`, `after_seq`, `before_seq`, `from` and `to` (ground time, as the `ground_time` of a
/// record or in microseconds since 1970), `text`, `limit`, and `filter=<field>:<op>:<value>` (repeatable) on declared
/// fields. Anything else, or a value that does not parse, is a 400.
fn query(params: &[(String, String)]) -> Result<Query, ApiError> {
    fn number<T: std::str::FromStr>(key: &str, value: &str) -> Result<T, ApiError> {
        value.parse().map_err(|_| ApiError::bad_request(format!("{key}={value} is not a valid number")))
    }
    fn ground_time(key: &str, value: &str) -> Result<Timestamp, ApiError> {
        let time = value.parse().ok().map(Timestamp).or_else(|| Timestamp::from_iso(value));
        let message =
            || format!("{key}={value} is neither a time like 2026-01-31T12:00:00Z nor microseconds since 1970");
        time.ok_or_else(|| ApiError::bad_request(message()))
    }
    let mut q = Query::default();
    let mut time = TimeRange::default();
    for (key, value) in params {
        match key.as_str() {
            "kind" => q.kinds.extend(value.split(',').filter(|k| !k.is_empty()).map(str::to_string)),
            "id" => {
                for id in value.split(',') {
                    q.ids.push(number(key, id)?);
                }
            }
            // `run=all`: every run of the database (STO-5).
            "run" if value == "all" => q.all_runs = true,
            "run" => q.run = Some(number(key, value)?),
            "after_seq" => q.after_seq = Some(number(key, value)?),
            "before_seq" => q.before_seq = Some(number(key, value)?),
            "from" => time.from = Some(ground_time(key, value)?),
            "to" => time.to = Some(ground_time(key, value)?),
            "text" => q.text = Some(value.clone()),
            // In a `Query` 0 stands for the default page; a request that wants it leaves `limit` out.
            "limit" => match number(key, value)? {
                0 => return Err(ApiError::bad_request("limit must be at least 1")),
                limit => q.limit = limit,
            },
            "filter" => {
                let mut parts = value.splitn(3, ':');
                let (Some(field), Some(op), Some(operand)) = (parts.next(), parts.next(), parts.next()) else {
                    return Err(ApiError::bad_request(format!("filter={value} is not <field>:<op>:<value>")));
                };
                q.filters.push(FieldFilter { field: field.into(), op: op.parse()?, value: json!(operand) });
            }
            _ => return Err(ApiError::bad_request(format!("unknown parameter \"{key}\""))),
        }
    }
    if time.from.is_some() || time.to.is_some() {
        q.time = Some(time);
    }
    Ok(q)
}

/// The most a client of the stream may send in one message: the payload of a ping.
const MAX_INPUT: usize = 125;

/// `WS /api/v1/stream?kind=&after_seq=`: stored records after `after_seq`, then live
/// ones, each as `{"type": "record", "record": ...}`. Without `after_seq`, live only.
/// `{"type": "live", "seq": ...}` is sent once, when the stored records have all been
/// sent and every later record is live; `seq` is the last record sent (0 for none).
/// A client that falls too far behind gets `{"type": "lagged", "last_seq": ...}` and
/// the connection is closed; it reconnects with `after_seq=<last_seq>` (API-6).
/// A stream over the limit of open streams is refused (503 `too_many_streams`).
/// A text or binary message of the client closes the stream. So does its silence: it is sent a ping every
/// `Limits::stream_alive` and is dropped when nothing came from it since the ping before.
async fn stream(
    State(core): Shared,
    Params(params): Pairs,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
    streams: Streams,
) -> Result<Response, ApiError> {
    let q = query(&params)?;
    if let Some((key, _)) = params.iter().find(|(key, _)| key != "kind" && key != "after_seq") {
        return Err(ApiError::bad_request(format!("the stream does not take \"{key}\"")));
    }
    // Checks the kinds exist before the upgrade, so a mistake is a 400 answer. Only a stream that starts in
    // the stored records reads storage: one of new records is opened while storage is failed.
    let first = Query { kinds: q.kinds.clone(), limit: 1, ..Default::default() };
    match q.after_seq {
        Some(_) => drop(core.records.query(first).await?),
        None => core.records.check(first)?,
    }
    let upgrade = upgrade.map_err(|_| ApiError::bad_request("the stream is a WebSocket"))?;
    let open = streams.open.try_acquire_owned().map_err(|_| {
        let message = "too many record streams are open: close a page or a client that follows records";
        core.status.count("streams_refused", 1);
        core.status.warn(message);
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "too_many_streams", message)
    })?;
    // The stream takes no input: nothing larger than a control frame is read into memory.
    let upgrade = upgrade.max_message_size(MAX_INPUT).max_frame_size(MAX_INPUT);
    Ok(upgrade.on_upgrade(move |socket| feed(socket, core, q, (streams.send, streams.alive), open)))
}

async fn feed(
    mut socket: WebSocket,
    core: Arc<Core>,
    q: Query,
    (send, alive): (std::time::Duration, std::time::Duration),
    _open: OwnedSemaphorePermit,
) {
    let mut records = core.records.subscribe(Filter { kinds: q.kinds }, q.after_seq);
    let mut asked = tokio::time::interval_at(tokio::time::Instant::now() + alive, alive);
    // Whether the client sent anything since the last ping.
    let mut heard = true;
    loop {
        let message = tokio::select! {
            next = records.next_item() => match next {
                Ok(StreamItem::Record(record)) => json!({"type": "record", "record": record.to_json()}),
                Ok(StreamItem::Live { seq }) => json!({"type": "live", "seq": seq.to_string()}),
                Err(StreamEnd::Lagged { last_seq }) => {
                    let lagged = json!({"type": "lagged", "last_seq": last_seq.to_string()});
                    let limit = std::time::Duration::from_secs(1);
                    let _ = tokio::time::timeout(limit, socket.send(Message::Text(lagged.to_string().into()))).await;
                    return;
                }
                Err(StreamEnd::Closed) => return,
            },
            received = socket.recv() => match received {
                // A ping, which is answered, or a pong.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                    heard = true;
                    continue;
                }
                Some(Ok(Message::Text(_) | Message::Binary(_))) => {
                    let reason = "the stream takes no input".into();
                    let close = Message::Close(Some(CloseFrame { code: close_code::UNSUPPORTED, reason }));
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), socket.send(close)).await;
                    return;
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
            },
            _ = asked.tick() => {
                // A host that is gone sends no close: without this its stream would be held for ever.
                if !std::mem::take(&mut heard) {
                    tracing::warn!("stream client gives no sign of life: connection dropped");
                    return;
                }
                if !matches!(tokio::time::timeout(send, socket.send(Message::Ping(Default::default()))).await, Ok(Ok(()))) {
                    return;
                }
                continue;
            }
        };
        // A client that stopped reading must not hold the task and its records for ever.
        match tokio::time::timeout(send, socket.send(Message::Text(message.to_string().into()))).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return,
            Err(_) => {
                tracing::warn!("stream client does not read: connection dropped");
                return;
            }
        }
    }
}

/// `POST /api/v1/raw {"data": <base64>}`: send bytes as one packet, framed like any other.
async fn raw(State(core): Shared, headers: axum::http::HeaderMap, Json(body): Json<Value>) -> Answer {
    let client = headers.get("x-groundkit-client").and_then(|v| v.to_str().ok()).unwrap_or("api");
    only_members(&body, &["data"])?;
    let data = body["data"].as_str().ok_or_else(|| ApiError::bad_request("\"data\" is missing"))?;
    let packet = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| ApiError::bad_request(format!("\"data\" is not base64: {e}")))?;
    let seq = core.uplink.send_packet(&packet, &Default::default(), client, true).await?;
    Ok(Json(json!({"sent": packet.len(), "seq": seq.to_string()})))
}

/// `POST /api/v1/link {"enabled": bool}` (LNK-22).
async fn link(State(core): Shared, Json(body): Json<Value>) -> Answer {
    only_members(&body, &["enabled"])?;
    let enabled = body["enabled"].as_bool().ok_or_else(|| ApiError::bad_request("\"enabled\" is not a boolean"))?;
    if core.uplink.read_only() {
        return Err(groundkit_core::SendError::ReadOnly.into());
    }
    core.link.set_enabled(enabled);
    tracing::info!(enabled, "link switched through the API");
    Ok(Json(json!({"enabled": enabled})))
}
