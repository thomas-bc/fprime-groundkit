//! The server shell: every HTTP request passes through here before plugin code runs.
//! It serves the generic record API, the WebSocket stream, the plugins' routes and the
//! page shell with the plugins' tab modules (docs/api.md; docs/architecture.md, "The page").

mod api;
mod ui;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use groundkit_core::{ApiError, Core, Error, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

pub use groundkit_core::API_VERSION;

/// The limits of the server.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long a client may take to send the header of a request, also of the next request of a connection
    /// it keeps open, and each further part of a request body, or to take a further part of what is sent to
    /// it; then the request ends and the connection is closed.
    pub read: Duration,
    /// Bytes a second a request body arrives at, at least, counted from its start with `read` to spare: a
    /// body sent slower, however regularly, ends as an error of the request.
    pub body_rate: u64,
    /// Connections served at once; one more waits to be accepted.
    pub connections: usize,
    /// Record streams open at once; one more is refused. Fewer than `connections`, so that streams,
    /// which stay open for as long as their clients want, always leave connections to requests.
    pub streams: usize,
    /// How long one message of the stream may take to be accepted by the client; then the stream is dropped.
    /// `read` applies too when it is the shorter: it bounds every write of a connection.
    pub stream_send: Duration,
    /// How often a stream asks its client for a sign of life (a WebSocket ping); a client that gave none
    /// since the ping before is gone, and its stream is dropped.
    pub stream_alive: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            read: Duration::from_secs(30),
            // A 64 MiB upload has 2 h 17 min, a 1 MiB JSON body 2 min 38 s: slower than any link an operator
            // works over, and one byte at a time no longer holds a connection.
            body_rate: 8 * 1024,
            connections: 256,
            streams: 128,
            stream_send: Duration::from_secs(10),
            stream_alive: Duration::from_secs(30),
        }
    }
}

/// How long the connections open at shutdown have to end.
const STOP_CONNECTIONS: Duration = Duration::from_secs(2);

/// Only same-origin scripts and connections: nothing inline, nothing evaluated (UI-5).
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; connect-src 'self'; frame-ancestors 'none'";

/// The whole application: core routes, each plugin's routes under its prefix, the UI.
pub fn router(core: Arc<Core>) -> Router {
    application(core, Limits::default())
}

fn application(core: Arc<Core>, limits: Limits) -> Router {
    let mut api = api::routes(core.clone(), &limits);
    for (plugin, routes) in &core.registry.routes {
        let supervised = middleware::from_fn_with_state((core.clone(), plugin.clone()), contain);
        let plugin_routes = routes.router.clone().with_state(core.context(plugin)).layer(supervised);
        api = api.nest(&format!("/{}", routes.prefix), plugin_routes);
    }
    let not_found = || async { ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such route") };
    let versions = || async { axum::Json(serde_json::json!({"versions": [groundkit_core::API_VERSION]})) };
    let same_run = middleware::from_fn_with_state(core.clone(), same_run);
    let known_query = middleware::from_fn_with_state(core.clone(), api::known_query);
    let api = api.fallback(not_found).layer(known_query).layer(same_run).layer(middleware::from_fn(json_errors));
    // The path of the API with a slash is no route of the nested router: it gets the same answer here.
    let served = Router::new()
        .route("/api", axum::routing::get(versions))
        .route(&format!("{}/", groundkit_core::API_PATH), axum::routing::any(not_found))
        .nest(groundkit_core::API_PATH, api);
    let served = if core.config.no_page { served } else { served.merge(ui::routes(core.clone())) };
    served
        .layer(DefaultBodyLimit::max(core.config.max_body_bytes))
        .layer(middleware::from_fn_with_state(limits, body_in_time))
        .layer(middleware::from_fn_with_state(core, this_server))
        .layer(middleware::from_fn(security_headers))
}

fn cannot_listen(address: &str, error: &std::io::Error) -> Error {
    Error::Config(format!("cannot listen on {}", groundkit_core::options::listen_error("--bind", address, error)))
}

/// The socket addresses the configured address stands for. `bind` listens on them and `check` stops here:
/// an address `run` cannot read is refused by both, in the same words.
pub async fn listen_addresses(address: &str) -> Result<Vec<std::net::SocketAddr>> {
    let addresses = tokio::net::lookup_host(address).await.map_err(|e| cannot_listen(address, &e))?;
    Ok(addresses.collect())
}

/// Bind the configured address. Separate from `serve` so that a taken port stops startup.
pub async fn bind(address: &str) -> Result<TcpListener> {
    let addresses = listen_addresses(address).await?;
    TcpListener::bind(&addresses[..]).await.map_err(|e| cannot_listen(address, &e))
}

/// Serve HTTP/1.1 until `shutdown` completes, within `limits`.
pub async fn serve(
    core: Arc<Core>,
    listener: TcpListener,
    limits: Limits,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    use hyper_util::rt::{TokioIo, TokioTimer};
    let app = application(core.clone(), limits);
    let mut server = hyper::server::conn::http1::Builder::new();
    server.timer(TokioTimer::new()).header_read_timeout(limits.read);
    let connections = Arc::new(tokio::sync::Semaphore::new(limits.connections));
    // Told to end at shutdown; closed when the last connection has ended.
    let (stop, _) = tokio::sync::watch::channel(());
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let accepted = async {
            // Taken before the connection is: the one over the limit waits in the queue of the listener.
            let permit = connections.clone().acquire_owned().await;
            (listener.accept().await, permit)
        };
        let (stream, permit) = tokio::select! {
            _ = &mut shutdown => break,
            (accepted, permit) = accepted => match accepted {
                Ok((stream, _)) => (stream, permit),
                Err(e) => {
                    // Out of descriptors, or the peer is gone already: the next one may be accepted.
                    tracing::warn!(error = %e, "a connection was not accepted");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        let service = hyper_util::service::TowerToHyperService::new(app.clone());
        // The permit goes with the stream: a WebSocket outlives the HTTP connection it began as.
        let stream = Counted { stream, _permit: permit, stalled_after: limits.read, stalled: None };
        let stream = TokioIo::new(stream);
        let connection = server.serve_connection(stream, service).with_upgrades();
        let mut stopping = stop.subscribe();
        tokio::spawn(async move {
            let mut connection = std::pin::pin!(connection);
            tokio::select! {
                _ = &mut connection => return,
                _ = stopping.changed() => connection.as_mut().graceful_shutdown(),
            }
            let _ = connection.await;
        });
    }
    // Before the open requests are waited for: one that ends from here on is refused what a stop undoes.
    core.stopping();
    stop.send_replace(());
    if tokio::time::timeout(STOP_CONNECTIONS, stop.closed()).await.is_err() {
        tracing::warn!("connections still open after {} s are closed", STOP_CONNECTIONS.as_secs());
    }
    Ok(())
}

/// A connection that counts toward `Limits::connections` until it is closed, and that is closed when
/// its client takes nothing of what is written to it for `stalled_after`.
struct Counted<P> {
    stream: tokio::net::TcpStream,
    _permit: P,
    stalled_after: Duration,
    /// Ends when the write being waited for is late; `None` while no write waits.
    stalled: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl<P: Unpin> tokio::io::AsyncRead for Counted<P> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}

impl<P: Unpin> tokio::io::AsyncWrite for Counted<P> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        use std::{future::Future, task::Poll};
        let this = &mut *self;
        if let Poll::Ready(written) = std::pin::Pin::new(&mut this.stream).poll_write(cx, buffer) {
            this.stalled = None;
            return Poll::Ready(written);
        }
        let limit = this.stalled_after;
        let stalled = this.stalled.get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        let error = || std::io::Error::new(std::io::ErrorKind::TimedOut, "the client stopped reading");
        stalled.as_mut().poll(cx).map(|()| Err(error()))
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// The name or address of a `Host` header or of the host of an origin, without the port and the brackets
/// of an IPv6 address. `None` for anything that is not `name` or `name:port`.
fn host_name(host: &str) -> Option<&str> {
    let authority: axum::http::uri::Authority = host.parse().ok()?;
    let name = authority.host();
    // Nothing but the name and the port: no user part, and no text between the name and the port.
    let rest = &host[name.len()..];
    let whole = rest.is_empty() || authority.port().is_some_and(|port| rest.strip_prefix(':') == Some(port.as_str()));
    if host.contains('@') || !whole {
        return None;
    }
    Some(host[..name.len()].trim_start_matches('[').trim_end_matches(']'))
}

/// Whether `host`, the `Host` of a request, is this server: `localhost`, a loopback address, the
/// address of `--bind` (any address when that is every interface) or a name of `--allow-host`.
/// A name that only resolves to this machine is not: that is how a page of another site reaches
/// a server of the local network through the browser of an operator (DNS rebinding).
fn is_this_server(host: &str, config: &groundkit_core::Config) -> bool {
    let Some(name) = host_name(host) else { return false };
    let bound = host_name(&config.bind).unwrap_or_default();
    if name.eq_ignore_ascii_case("localhost")
        || name.eq_ignore_ascii_case(bound)
        || config.allowed_hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(name))
    {
        return true;
    }
    let every_interface = bound.parse().is_ok_and(|bound: std::net::IpAddr| bound.is_unspecified());
    name.parse().is_ok_and(|address: std::net::IpAddr| address.is_loopback() || every_interface)
}

/// Why a request is not served: it reached this server under a name that is not its own, or a page
/// of another site sent it. A browser names the page in `Origin`; a program that is no browser sends none.
fn refusal(request: &Request, config: &groundkit_core::Config) -> Option<String> {
    let header = |name| request.headers().get(name).and_then(|value| value.to_str().ok());
    let Some(host) = header(header::HOST).or(request.uri().authority().map(|authority| authority.as_str())) else {
        return Some("the request names no host".into());
    };
    if !is_this_server(host, config) {
        let (host, name) = (groundkit_core::visible(host), groundkit_core::visible(host_name(host).unwrap_or(host)));
        return Some(format!("\"{host}\" is not a name of this server: start it with --allow-host {name}"));
    }
    // A value that is not text is not an absent header: it names no page of this server.
    let origin = request.headers().get(header::ORIGIN)?;
    let Ok(origin) = origin.to_str() else {
        let origin = String::from_utf8_lossy(origin.as_bytes());
        return Some(format!("the page at {} is not this server", groundkit_core::visible(&origin)));
    };
    // The scheme is not compared: behind a proxy that adds TLS the page is `https` and this server is not.
    let page = ["http://", "https://"].iter().find_map(|scheme| origin.strip_prefix(scheme));
    let same = page.is_some_and(|page| host_name(page).is_some() && page.eq_ignore_ascii_case(host));
    (!same).then(|| format!("the page at {} is not this server", groundkit_core::visible(origin)))
}

/// A request body that stops arriving for `Limits::read`, or arrives slower than `Limits::body_rate`,
/// ends as an error of the request, for every route.
async fn body_in_time(State(limits): State<Limits>, request: Request, next: Next) -> Response {
    let in_time = |body| InTime { body, limits, began: None, received: 0, late: None };
    next.run(request.map(|body| axum::body::Body::new(in_time(body)))).await
}

/// A body whose every part arrives within `limits.read` and which, as a whole, arrives at
/// `limits.body_rate`. It is the body it wraps in all else: a route still reads the size the request
/// announces (`size_hint`) before it reads the content.
struct InTime {
    body: axum::body::Body,
    limits: Limits,
    /// When the body was first asked for.
    began: Option<tokio::time::Instant>,
    /// Bytes of the body so far.
    received: u64,
    /// Ends when the part being waited for is late; `None` while no part is waited for.
    late: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl hyper::body::Body for InTime {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        use std::{future::Future, task::Poll};
        let this = &mut *self;
        let now = tokio::time::Instant::now();
        let began = *this.began.get_or_insert(now);
        // When the bytes so far are due at the rate: parts that keep coming do not move it as they like.
        let due = |received: u64| {
            let rate = this.limits.body_rate.max(1);
            began
                + this.limits.read
                + Duration::from_secs(received / rate)
                + Duration::from_nanos(received % rate * 1_000_000_000 / rate)
        };
        let slow = || Some(Err(axum::Error::new("the body of the request arrives too slowly")));
        if let Poll::Ready(part) = std::pin::Pin::new(&mut this.body).poll_frame(cx) {
            this.late = None;
            if let Some(Ok(frame)) = &part {
                let before = this.received;
                this.received += frame.data_ref().map_or(0, |data| data.len() as u64);
                // The part is in time when what came before it was: its own bytes are not asked to be early.
                if now > due(before) {
                    return Poll::Ready(slow());
                }
            }
            return Poll::Ready(part);
        }
        // A body sent slower than the rate is found at its next part, which comes within `read` or never.
        let stalled = now + this.limits.read;
        let late = this.late.get_or_insert_with(|| Box::pin(tokio::time::sleep_until(stalled)));
        late.as_mut().poll(cx).map(|()| Some(Err(axum::Error::new("the body of the request stopped arriving"))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

async fn this_server(State(core): State<Arc<Core>>, request: Request, next: Next) -> Response {
    match refusal(&request, &core.config) {
        Some(message) => {
            axum::response::IntoResponse::into_response(ApiError::new(StatusCode::FORBIDDEN, "forbidden", message))
        }
        None => next.run(request).await,
    }
}

/// Run a plugin's route in its own task, so that a panic there becomes a 500 answer,
/// a `gds.plugin_fault` record and a fault in the status; the server keeps running (MNT-7).
async fn contain(State((core, plugin)): State<(Arc<Core>, String)>, request: Request, next: Next) -> Response {
    match tokio::spawn(next.run(request)).await {
        Ok(response) => response,
        Err(e) => {
            let message = match e.try_into_panic() {
                Ok(panic) => panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic without a message".into()),
                Err(_) => "route cancelled".into(),
            };
            groundkit_core::report_fault(&core.records, &core.status, &plugin, &message).await;
            let message = format!("plugin {plugin} failed: {message}");
            axum::response::IntoResponse::into_response(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "plugin_fault",
                message,
            ))
        }
    }
}

/// A client that names the run it takes for the live one (`x-groundkit-run`) is refused once the GDS writes
/// another: a page left open across a restart sends no command while it still shows the run before. A GDS
/// without `--database` writes run 1 at every start: the client may name the time the run started as well
/// (`x-groundkit-started`, `started` of `/status`).
async fn same_run(State(core): State<Arc<Core>>, request: Request, next: Next) -> Response {
    // Compared as bytes: a value that is not text is another run, not an absent header.
    let Some(message) = another_run(&core, request.headers()) else { return next.run(request).await };
    axum::response::IntoResponse::into_response(ApiError::new(StatusCode::CONFLICT, "run_changed", message))
}

/// What to answer a request whose headers name a run, or a start of it, that is not the live one.
fn another_run(core: &Core, headers: &axum::http::HeaderMap) -> Option<String> {
    let named = |header| headers.get(header).map(|value| value.as_bytes());
    let text = |value| groundkit_core::visible(&String::from_utf8_lossy(value)).to_string();
    let started = core.run.started.to_iso();
    match (named("x-groundkit-run"), named("x-groundkit-started")) {
        (Some(run), _) if run != core.run.run.to_string().as_bytes() => {
            Some(format!("the live run is {}, not {}", core.run.run, text(run)))
        }
        (_, Some(named)) if named != started.as_bytes() => {
            Some(format!("the live run started at {started}, not at {}", text(named)))
        }
        _ => None,
    }
}

/// Every error of the API is `{"error": {"code", "message"}}` (API-8), also those the
/// framework answers itself: a body that is not JSON, a wrong method, a body too large.
async fn json_errors(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let status = response.status();
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !(status.is_client_error() || status.is_server_error()) || is_json {
        return response;
    }
    let code = match status {
        StatusCode::BAD_REQUEST => "bad_request",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        StatusCode::UNPROCESSABLE_ENTITY => "invalid",
        _ if status.is_client_error() => "bad_request",
        _ => "internal",
    };
    // The framework's text says what was wrong; it is short.
    let text = axum::body::to_bytes(response.into_body(), 4096).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&text).trim().to_string();
    let message = match text.is_empty() {
        true => status.canonical_reason().unwrap_or("error").to_string(),
        false => text,
    };
    axum::response::IntoResponse::into_response(ApiError::new(status, code, message))
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}
