//! The public API of a running GDS (`/api/v1`), as the command-line tools use it: requests, the record
//! stream, and errors that say whether the GDS was reached and what it answered.

use futures_util::StreamExt;
use groundkit_core::clap::{Arg, ArgMatches};
use groundkit_core::serde_json::{self, Value};
use groundkit_core::{CliEnv, Dictionary};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Error, Message};

pub use reqwest::StatusCode;

/// The API version this client speaks.
pub const API_VERSION: u64 = groundkit_core::API_VERSION as u64;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// No connection was made: nothing was sent.
    #[error("{0}")]
    NoServer(String),
    /// The GDS answered with an error: its status, and `code` and `message` of the answer.
    #[error("{}{message}", if status.is_client_error() { String::new() } else { format!("{status}: ") })]
    Status { status: StatusCode, code: String, message: String },
    /// No answer, or one that is not of this API: whether the request took effect is not known.
    #[error("{0}")]
    Protocol(String),
}

/// A request the GDS refused as wrong is `Invalid`; every other failure is `Server`.
impl From<ClientError> for groundkit_core::Error {
    fn from(error: ClientError) -> Self {
        match &error {
            ClientError::Status { status, .. } if status.is_client_error() => {
                groundkit_core::Error::Invalid(error.to_string())
            }
            _ => groundkit_core::Error::Server(error.to_string()),
        }
    }
}

impl ClientError {
    /// What to print for a request that acts (a POST) and failed: one that got no answer says that
    /// whether `done` (`the command was sent`) is not known, since the GDS may act on it later.
    pub fn of_request(&self, done: &str) -> String {
        match self {
            ClientError::Protocol(_) => {
                format!("whether {done} is not known: {self}; check the records before sending again")
            }
            _ => self.to_string(),
        }
    }
}

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

/// How long the GDS has to answer a request or to open the stream.
const WAIT: Duration = Duration::from_secs(30);

/// The least rate at which the GDS takes a body (`Limits::body_rate` of its server), in bytes a second.
const BODY_RATE: u64 = 8 * 1024;

fn protocol(what: &str, error: impl std::fmt::Display) -> ClientError {
    ClientError::Protocol(format!("{what}: {error}"))
}

/// The error answer of the GDS. One without the JSON of the API (a proxy, a server that is no GDS) names its status.
fn refusal(status: StatusCode, body: &[u8]) -> ClientError {
    let error = &serde_json::from_slice::<Value>(body).unwrap_or_default()["error"];
    let code = error["code"].as_str().unwrap_or("error").to_string();
    let message = match error["message"].as_str() {
        Some(message) => message.to_string(),
        None if status.is_client_error() => format!("{status}: no message"),
        None => "no message".to_string(),
    };
    ClientError::Status { status, code, message }
}

/// A sequence number: the API writes them as text, being 64-bit.
pub fn seq(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

/// The address of the API from a `--url`: the scheme and `/api/v1` may be left out.
pub fn base_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let url = match url.split_once("://") {
        Some((scheme, rest)) => format!("{}://{rest}", scheme.to_ascii_lowercase()),
        None => format!("http://{url}"),
    };
    if url.ends_with("/api/v1") {
        url
    } else {
        format!("{url}/api/v1")
    }
}

/// The `--url` of a subcommand that talks to a running GDS; `Client::for_cli` reads it.
pub fn url_arg() -> Arg {
    Arg::new("url").long("url").value_name("URL").help("Address of the running GDS [default: the configured --bind]")
}

/// Runs `future` to its end on a runtime of this thread: the body of a subcommand, which is not asynchronous.
pub fn block_on<F: std::future::Future>(future: F) -> groundkit_core::Result<F::Output> {
    let runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(groundkit_core::Error::Io)?;
    Ok(runtime.block_on(future))
}

#[derive(Clone)]
pub struct Client {
    base: String,
    http: reqwest::Client,
    name: String,
    wait: Duration,
}

impl Client {
    /// `base` ends in `/api/v1`; `name` is what the GDS records with what this client sends.
    pub fn new(base: String, name: String) -> Client {
        // No connection is kept between requests: one kept across a restart of the GDS fails the
        // next request, and one made on another runtime is never answered.
        // No redirect is followed: reqwest sends a redirected POST again as a GET, whose answer is not that of the POST.
        let builder = reqwest::Client::builder().pool_max_idle_per_host(0).redirect(reqwest::redirect::Policy::none());
        let http = builder.build().unwrap_or_default();
        Client { base, http, name, wait: WAIT }
    }

    /// The client of a subcommand: of the GDS at `--url` (`url_arg`), else at the configured `--bind`.
    pub fn for_cli(args: &ArgMatches, env: &CliEnv, name: &str) -> groundkit_core::Result<Client> {
        let base = match args.try_get_one::<String>("url").ok().flatten() {
            Some(url) => {
                // Without a host the path would be read as one: a request to a machine named `api`.
                let host = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
                if host.starts_with(['/', ':']) || host.is_empty() {
                    let refused = format!("--url: {url:?} names no host (host:port, or a URL)");
                    return Err(groundkit_core::Error::Config(refused));
                }
                base_url(url)
            }
            None => (env.client)()?.base_url,
        };
        Ok(Client::new(base, name.to_string()))
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The body of the answer; an error status is `ClientError::Status`.
    async fn answer(&self, request: reqwest::RequestBuilder) -> Result<Vec<u8>> {
        self.answer_within(request, self.wait).await
    }

    async fn answer_within(&self, request: reqwest::RequestBuilder, limit: Duration) -> Result<Vec<u8>> {
        let request = request.header("x-groundkit-client", &self.name).timeout(limit);
        let response = request.send().await.map_err(|e| match (e.is_connect(), e.is_timeout()) {
            (true, _) => ClientError::NoServer(format!("no GDS answers at {}: {e}", self.base)),
            (false, true) => ClientError::Protocol(format!("the GDS at {} did not answer within {limit:?}", self.base)),
            (false, false) => protocol(&format!("the GDS at {} did not answer", self.base), e),
        })?;
        let status = response.status();
        if status.is_redirection() {
            let to = response.headers().get(reqwest::header::LOCATION).and_then(|to| to.to_str().ok());
            let message = format!(
                "the address redirects to {}: no redirect is followed, give --url the address of the GDS",
                to.unwrap_or("an address it does not name")
            );
            return Err(ClientError::Status { status, code: "redirect".into(), message });
        }
        let body = response.bytes().await.map_err(|e| protocol("the answer of the GDS was cut", e))?;
        if status.is_success() {
            return Ok(body.to_vec());
        }
        Err(refusal(status, &body))
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value> {
        parsed(self.answer(request).await?)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.json(self.http.get(self.url(path)).query(query)).await
    }

    /// The answer of a route that is not JSON (a downlinked file).
    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>> {
        self.answer(self.http.get(self.url(path))).await
    }

    pub async fn post(&self, path: &str, query: &[(&str, &str)], body: &Value) -> Result<Value> {
        self.json(self.http.post(self.url(path)).query(query).json(body)).await
    }

    /// A request whose body is not JSON (a file to uplink), or empty. A body has the time the GDS gives
    /// it, its first 30 s and then `BODY_RATE`, before the time of the answer: its size sets the limit.
    pub async fn post_bytes(&self, path: &str, query: &[(&str, &str)], body: Vec<u8>) -> Result<Value> {
        let size = body.len() as u64;
        let sending = match size {
            0 => Duration::ZERO,
            _ => WAIT + Duration::from_millis(size.saturating_mul(1000) / BODY_RATE),
        };
        let request = self.http.post(self.url(path)).query(query).body(body);
        parsed(self.answer_within(request, self.wait + sending).await?)
    }

    /// What `/version` answers. Refuses a GDS that speaks another API version, naming both (API-9):
    /// one that has no `/api/v1` says which versions it serves at `/api`.
    pub async fn check_version(&self) -> Result<Value> {
        let served = match self.get("/version", &[]).await {
            Ok(version) if version["api"].as_u64() == Some(API_VERSION) => return Ok(version),
            Ok(version) => version["api"].to_string(),
            Err(ClientError::Status { status: StatusCode::NOT_FOUND, .. }) => {
                let versions = self.base.trim_end_matches(groundkit_core::API_PATH).to_string() + "/api";
                match self.json(self.http.get(versions)).await {
                    Ok(answer) if answer["versions"].is_array() => answer["versions"].to_string(),
                    _ => "unknown".to_string(),
                }
            }
            Err(other) => return Err(other),
        };
        Err(ClientError::Protocol(format!(
            "this command line speaks API version {API_VERSION}, the GDS at {} speaks version {served}",
            self.base
        )))
    }

    /// The dictionary the GDS runs on, read as the GDS reads it: one it would refuse is an error here too.
    pub async fn dictionary(&self) -> Result<Dictionary> {
        let text = self.get_bytes("/dictionary").await?;
        Dictionary::parse(&self.url("/dictionary"), &String::from_utf8_lossy(&text))
            .map_err(|e| ClientError::Protocol(e.to_string()))
    }

    /// The record stream of `kinds` (comma separated): the records after `after`, then the live ones;
    /// without `after`, the live ones only.
    pub async fn stream(&self, kinds: &str, after: Option<u64>) -> Result<Stream> {
        let from = after.map(|seq| format!("&after_seq={seq}")).unwrap_or_default();
        let url = format!("{}/stream?kind={kinds}{from}", self.base.replacen("http", "ws", 1));
        let no_stream = format!("no stream at {url}");
        match tokio::time::timeout(self.wait, async { open(&url, connected(&url).await?).await }).await {
            Ok(Ok(socket)) => Ok(Stream(socket)),
            Ok(Err(Refused::Answer(error))) => Err(error),
            Ok(Err(Refused::Stream(e))) => Err(protocol(&no_stream, e)),
            Err(_) => Err(protocol(&no_stream, format!("the GDS did not answer within {:?}", self.wait))),
        }
    }
}

/// Why a stream did not open: the error answer of the GDS, or no answer of a stream.
enum Refused {
    Answer(ClientError),
    Stream(Error),
}

/// The most that is read of the body of a refusal, and how long the part that came after the head is waited for.
const REFUSAL_BYTES: usize = 64 * 1024;
const REFUSAL_WAIT: Duration = Duration::from_secs(2);

/// The connection a stream at `url` is asked on.
async fn connected(url: &str) -> Result<tokio::net::TcpStream, Refused> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, error::UrlError};
    let request = url.into_client_request().map_err(Refused::Stream)?;
    let uri = request.uri();
    let port = match uri.scheme_str() {
        Some("ws") => uri.port_u16().unwrap_or(80),
        Some("wss") => return Err(Refused::Stream(Error::Url(UrlError::TlsFeatureNotEnabled))),
        _ => return Err(Refused::Stream(Error::Url(UrlError::UnsupportedUrlScheme))),
    };
    let host = uri.host().ok_or(Refused::Stream(Error::Url(UrlError::NoHostName)))?;
    let host = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    tokio::net::TcpStream::connect((host, port)).await.map_err(|e| Refused::Stream(Error::Io(e)))
}

/// Asks for the stream at `url` on `io`. A refusal is read whole: the handshake keeps of its body the bytes
/// that came with the head, and a proxy, or a server that writes twice, sends the rest after. What is read
/// of it is bounded in size and in time; a body that stays short is the answer without a message.
async fn open<S>(url: &str, io: S) -> Result<tokio_tungstenite::WebSocketStream<Shared<S>>, Refused>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncReadExt;
    let io = Shared(std::sync::Arc::new(std::sync::Mutex::new(io)));
    let mut rest = Shared(io.0.clone());
    let refused = match tokio_tungstenite::client_async(url, io).await {
        Ok((socket, _)) => return Ok(socket),
        Err(Error::Http(refused)) => refused,
        Err(e) => return Err(Refused::Stream(e)),
    };
    let mut body = refused.body().clone().unwrap_or_default();
    let length = refused.headers().get("content-length").and_then(|length| length.to_str().ok()?.parse::<usize>().ok());
    let whole = |body: &[u8]| match length {
        Some(length) => body.len() >= length.min(REFUSAL_BYTES),
        // No length: until the body is the JSON of an answer, the connection ends, or the limit.
        None => body.len() >= REFUSAL_BYTES || serde_json::from_slice::<Value>(body).is_ok(),
    };
    let read = async {
        let mut part = [0u8; 4096];
        while !whole(&body) {
            match rest.read(&mut part).await {
                Ok(0) | Err(_) => break,
                Ok(count) => body.extend_from_slice(&part[..count]),
            }
        }
    };
    let _ = tokio::time::timeout(REFUSAL_WAIT, read).await;
    Err(Refused::Answer(refusal(refused.status(), &body)))
}

/// A connection that two hold: the stream, and `open`, which reads from it what a refusal left unread.
struct Shared<S>(std::sync::Arc<std::sync::Mutex<S>>);

impl<S: Unpin> Shared<S> {
    fn with<T>(&self, poll: impl FnOnce(std::pin::Pin<&mut S>) -> T) -> T {
        poll(std::pin::Pin::new(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner())))
    }
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Shared<S> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.with(|io| io.poll_read(cx, buf))
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Shared<S> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.with(|io| io.poll_write(cx, buf))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.with(|io| io.poll_flush(cx))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.with(|io| io.poll_shutdown(cx))
    }
}

fn parsed(body: Vec<u8>) -> Result<Value> {
    serde_json::from_slice(&body).map_err(|e| protocol("the answer of the GDS is not JSON", e))
}

/// What the record stream sends.
#[derive(Debug, PartialEq)]
pub enum StreamMessage {
    Record(Value),
    /// Every stored record asked for was sent: the ones that follow are live. With the last sequence number.
    Live(Option<u64>),
    /// The GDS dropped this client for being slow; the stream is to be opened again after this sequence number.
    Lagged(Option<u64>),
}

pub struct Stream(tokio_tungstenite::WebSocketStream<Shared<tokio::net::TcpStream>>);

impl Stream {
    /// The next message; an error when the stream ended.
    pub async fn next(&mut self) -> Result<StreamMessage> {
        loop {
            let text = match self.0.next().await {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Close(_))) | None => {
                    return Err(ClientError::Protocol("the GDS closed the stream".into()))
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(protocol("the stream failed", e)),
            };
            let mut message: Value = serde_json::from_str(&text).map_err(|e| protocol("the stream sent no JSON", e))?;
            match message["type"].as_str() {
                Some("record") => return Ok(StreamMessage::Record(message["record"].take())),
                Some("live") => return Ok(StreamMessage::Live(seq(&message["seq"]))),
                Some("lagged") => return Ok(StreamMessage::Lagged(seq(&message["last_seq"]))),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::axum::extract::ws::{Message as Sent, WebSocketUpgrade};
    use groundkit_core::axum::routing::{get, post};
    use groundkit_core::axum::{Json, Router};
    use serde_json::json;

    /// A stand-in for the GDS on a free port; its API address.
    async fn served(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { groundkit_core::axum::serve(listener, router).await.unwrap() });
        base
    }

    fn client(base: String) -> Client {
        Client::new(base, "test".into())
    }

    /// A client that gives the GDS 200 ms where `client` gives it 30 s.
    fn hurried(base: String) -> Client {
        Client { wait: Duration::from_millis(200), ..client(base) }
    }

    /// What the GDS answers when it refuses the stream, as it refuses a request.
    fn refusing(status: StatusCode, code: &'static str, message: &'static str) -> Router {
        let refuse = move || async move { (status, Json(json!({"error": {"code": code, "message": message}}))) };
        Router::new().route("/api/v1/stream", get(refuse)).route("/api/v1/records", get(refuse))
    }

    #[test]
    fn the_address_may_leave_out_scheme_and_path() {
        assert_eq!(base_url("127.0.0.1:5000"), "http://127.0.0.1:5000/api/v1");
        assert_eq!(base_url("http://gds:5000/"), "http://gds:5000/api/v1");
        assert_eq!(base_url("https://gds/api/v1"), "https://gds/api/v1");
        assert_eq!(base_url("HTTP://GDS:5000"), "http://GDS:5000/api/v1");
    }

    #[tokio::test]
    async fn a_scheme_in_upper_case_serves_the_stream_as_it_serves_requests() {
        let stream = |upgrade: WebSocketUpgrade| async { upgrade.on_upgrade(|_| async {}) };
        let router = Router::new()
            .route("/api/v1/version", get(|| async { Json(json!({"api": 1})) }))
            .route("/api/v1/stream", get(stream));
        let api = client(base_url(&served(router).await.replacen("http", "HTTP", 1)));
        api.check_version().await.unwrap();
        if let Err(error) = api.stream("fprime.event", None).await {
            panic!("requests are served, the stream is not: {error}");
        }
    }

    #[test]
    fn a_sequence_number_is_text_or_a_number() {
        assert_eq!(seq(&json!("18446744073709551615")), Some(u64::MAX));
        assert_eq!(seq(&json!(7)), Some(7));
        assert_eq!(seq(&json!("x")), None);
    }

    #[tokio::test]
    async fn answers_and_refusals_are_told_apart() {
        let refuse = |status: StatusCode, code: &'static str| {
            move || async move { (status, Json(json!({"error": {"code": code, "message": "why"}}))) }
        };
        let router = Router::new()
            .route("/api/v1/version", get(|| async { Json(json!({"api": 1})) }))
            .route("/api/v1/wrong", get(refuse(StatusCode::UNPROCESSABLE_ENTITY, "invalid")))
            .route("/api/v1/down", get(refuse(StatusCode::SERVICE_UNAVAILABLE, "link_down")))
            .route("/api/v1/text", get(|| async { "not JSON" }));
        let api = client(served(router).await);
        assert_eq!(api.check_version().await.unwrap(), json!({"api": 1}));
        assert_eq!(api.get_bytes("/text").await.unwrap(), b"not JSON");
        assert!(matches!(api.get("/text", &[]).await, Err(ClientError::Protocol(_))));

        let wrong = api.get("/wrong", &[]).await.unwrap_err();
        assert_eq!(wrong.to_string(), "why");
        assert!(matches!(groundkit_core::Error::from(wrong), groundkit_core::Error::Invalid(_)));
        let down = api.get("/down", &[]).await.unwrap_err();
        assert_eq!(down.to_string(), "503 Service Unavailable: why");
        assert!(matches!(&down, ClientError::Status { message, .. } if message == "why"));
        assert!(matches!(groundkit_core::Error::from(down), groundkit_core::Error::Server(_)));
    }

    /// An error that is not of the API: of a proxy, of a server that is no GDS, of the server for a header too long.
    #[tokio::test]
    async fn an_error_without_a_json_body_names_its_status() {
        let router = Router::new()
            .route("/api/v1/long", get(|| async { StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE }))
            .route("/api/v1/proxy", get(|| async { (StatusCode::BAD_GATEWAY, "<html>Bad Gateway</html>") }));
        let api = client(served(router).await);
        let long = api.get("/long", &[]).await.unwrap_err();
        assert_eq!(long.to_string(), "431 Request Header Fields Too Large: no message");
        assert!(matches!(&long, ClientError::Status { code, .. } if code == "error"), "{long:?}");
        assert_eq!(api.get("/proxy", &[]).await.unwrap_err().to_string(), "502 Bad Gateway: no message");
    }

    /// A front that redirects: a POST followed as a GET would be answered by the list of the queue, as if queued.
    #[tokio::test]
    async fn a_redirect_is_an_error_that_names_where_and_nothing_is_sent_again() {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let queue = move || async move {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Json(json!({"paused": false, "files": []}))
        };
        let gds = served(Router::new().route("/api/v1/files/uplink", get(queue.clone()).post(queue))).await;
        for status in [301, 302, 303, 307, 308] {
            let to = format!("{gds}/files/uplink");
            let moved =
                move || async move { (StatusCode::from_u16(status).unwrap(), [(reqwest::header::LOCATION, to)]) };
            let api = client(served(Router::new().route("/api/v1/files/uplink", post(moved))).await);
            let answer = api.post_bytes("/files/uplink", &[("name", "a")], b"content".to_vec()).await;
            let Err(error) = answer else {
                panic!("{status}: nothing was posted to the GDS, the answer is {answer:?}")
            };
            assert!(matches!(&error, ClientError::Status { code, .. } if code == "redirect"), "{error:?}");
            let text = error.to_string();
            assert!(text.starts_with(&status.to_string()) && text.contains(&format!("{gds}/files/uplink")), "{text}");
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_refused_stream_says_what_the_gds_answered() {
        let hint = "\"gds:5000\" is not a name of this server: start it with --allow-host gds";
        let api = client(served(refusing(StatusCode::FORBIDDEN, "forbidden", hint)).await);
        let page = api.get("/records", &[]).await.unwrap_err();
        let Err(stream) = api.stream("fprime.event", None).await else { panic!("the stream opened") };
        assert_eq!((page.to_string().as_str(), stream.to_string().as_str()), (hint, hint));
        assert!(matches!(&stream, ClientError::Status { code, .. } if code == "forbidden"), "{stream:?}");
        assert!(matches!(groundkit_core::Error::from(stream), groundkit_core::Error::Invalid(_)));

        let full = "too many record streams are open: close a page or a client that follows records";
        let api = client(served(refusing(StatusCode::SERVICE_UNAVAILABLE, "too_many_streams", full)).await);
        let Err(stream) = api.stream("fprime.event", None).await else { panic!("the stream opened") };
        assert_eq!(stream.to_string(), format!("503 Service Unavailable: {full}"));
        assert!(matches!(groundkit_core::Error::from(stream), groundkit_core::Error::Server(_)));
    }

    /// The answer of a refusal as a proxy passes it on, or a server that writes twice: the head, then the body.
    /// The client is polled between the two, so it has read the head and nothing of the body.
    #[tokio::test]
    async fn a_refused_stream_whose_body_comes_after_the_head_says_what_the_gds_answered() {
        use std::future::Future;
        use tokio::io::AsyncWriteExt;
        let body = r#"{"error": {"code": "not_found", "message": "no stream here"}}"#;
        let head = |length: &str| format!("HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n{length}\r\n");
        let reason = |refused: Result<_, Refused>| match refused {
            Err(Refused::Answer(error)) => error.to_string(),
            Err(Refused::Stream(error)) => panic!("no answer was read: {error}"),
            Ok(_) => panic!("the stream opened"),
        };
        // With the length of the body, and without it (the body ends as its JSON does; the connection stays).
        for length in [format!("content-length: {}\r\n", body.len()), String::new()] {
            let (ours, mut theirs) = tokio::io::duplex(4096);
            theirs.write_all(head(&length).as_bytes()).await.unwrap();
            let mut asking = std::pin::pin!(open("ws://gds/api/v1/stream", ours));
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            if let std::task::Poll::Ready(early) = asking.as_mut().poll(&mut context) {
                panic!("the body was not waited for: {}", reason(early));
            }
            let (first, second) = body.split_at(20);
            theirs.write_all(first.as_bytes()).await.unwrap();
            assert!(asking.as_mut().poll(&mut context).is_pending(), "half of the body was taken for the whole");
            theirs.write_all(second.as_bytes()).await.unwrap();
            assert_eq!(reason(asking.await), "no stream here");
        }
    }

    /// The wait for the rest of a refusal is bounded: in size, and in time (the clock of the test is advanced).
    #[tokio::test(start_paused = true)]
    async fn the_body_of_a_refused_stream_is_read_within_a_size_and_a_time() {
        use tokio::io::AsyncWriteExt;
        let status = |refused: Result<_, Refused>| match refused {
            Err(Refused::Answer(error)) => error.to_string(),
            _ => panic!("no answer was read"),
        };
        // A body that never comes: the answer is the status, once the time is over.
        let (ours, mut theirs) = tokio::io::duplex(4096);
        theirs.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 61\r\n\r\n").await.unwrap();
        let before = tokio::time::Instant::now();
        assert_eq!(status(open("ws://gds/api/v1/stream", ours).await), "404 Not Found: no message");
        assert_eq!(before.elapsed(), REFUSAL_WAIT);
        // A body without end: no more than the limit is read of it.
        let (ours, mut theirs) = tokio::io::duplex(4096);
        theirs.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await.unwrap();
        let written = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = written.clone();
        tokio::spawn(async move {
            while theirs.write_all(&[b'x'; 1024]).await.is_ok() {
                count.fetch_add(1024, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let before = tokio::time::Instant::now();
        assert_eq!(status(open("ws://gds/api/v1/stream", ours).await), "502 Bad Gateway: no message");
        assert!(before.elapsed() < REFUSAL_WAIT, "the limit of size did not end the read");
        let written = written.load(std::sync::atomic::Ordering::SeqCst);
        assert!(written <= REFUSAL_BYTES + 2 * 4096, "{written} bytes were taken");
    }

    #[tokio::test]
    async fn a_stream_that_is_never_answered_ends_as_a_request_does() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = hurried(format!("http://{}/api/v1", listener.local_addr().unwrap()));
        // Connections are accepted and kept open; nothing is answered.
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        assert!(matches!(api.get("/version", &[]).await, Err(ClientError::Protocol(_))));
        let unanswered = api.post("/commands", &[], &json!({"name": "A.b"})).await.unwrap_err();
        assert_eq!(
            unanswered.of_request("the command was sent"),
            format!(
                "whether the command was sent is not known: the GDS at {} did not answer within 200ms; \
                 check the records before sending again",
                api.base()
            )
        );
        let stream = tokio::time::timeout(Duration::from_secs(20), api.stream("fprime.event", None)).await;
        let Ok(Err(error)) = stream else { panic!("the stream still waits for an answer") };
        assert!(
            matches!(&error, ClientError::Protocol(text) if text.ends_with("did not answer within 200ms")),
            "{error}"
        );
    }

    #[tokio::test]
    async fn only_a_request_that_was_written_and_not_answered_is_not_known() {
        // Takes the request and closes without an answer.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0u8; 4096]).await;
            }
        });
        let api = client(format!("http://{address}/api/v1"));
        let cut = api.post_bytes("/files/uplink", &[], b"content".to_vec()).await.unwrap_err();
        let text = cut.of_request("the file was taken");
        assert!(matches!(cut, ClientError::Protocol(_)), "{cut:?}");
        assert!(text.starts_with("whether the file was taken is not known: the GDS at "), "{text}");
        assert!(text.ends_with("; check the records before sending again"), "{text}");

        // No GDS took the connection: nothing was sent, and the refusal of a GDS is its own.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let none = client(format!("http://{closed}/api/v1")).post("/commands", &[], &json!({})).await.unwrap_err();
        assert!(matches!(none, ClientError::NoServer(_)), "{none:?}");
        assert_eq!(none.of_request("the command was sent"), none.to_string());
        let refused =
            ClientError::Status { status: StatusCode::CONFLICT, code: "c".into(), message: "link down".into() };
        assert_eq!(refused.of_request("the command was sent"), "link down");
    }

    #[tokio::test]
    async fn an_upload_has_the_time_the_gds_gives_its_body() {
        // A GDS that answers after five times what a request without a body is given.
        let slow = |body: groundkit_core::axum::body::Bytes| async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Json(json!({"received": body.len()}))
        };
        let api = hurried(served(Router::new().route("/api/v1/files/uplink", post(slow))).await);
        let answer = api.post_bytes("/files/uplink", &[], vec![0u8; 1024]).await;
        assert_eq!(answer.map_err(|e| e.to_string()), Ok(json!({"received": 1024})));
        let empty = api.post_bytes("/files/uplink", &[], Vec::new()).await;
        assert!(matches!(empty, Err(ClientError::Protocol(_))), "{empty:?}");
    }

    #[tokio::test]
    async fn the_dictionary_is_read_typed_and_a_wrong_one_is_refused() {
        let dictionary = |commands: Value| {
            let all = json!({"commands": commands, "events": [], "telemetryChannels": [], "typeDefinitions": []});
            Router::new().route("/api/v1/dictionary", get(move || async move { Json(all) }))
        };
        let good = dictionary(json!([{"name": "A.b.GO", "opcode": 7, "formalParams": [], "annotation": "Goes"}]));
        let read = client(served(good).await).dictionary().await.unwrap();
        assert_eq!((read.commands[0].opcode, read.commands[0].description.as_str()), (7, "Goes"));

        let no_opcode = dictionary(json!([{"name": "A.b.GO", "formalParams": []}]));
        let refused = client(served(no_opcode).await).dictionary().await.unwrap_err();
        assert!(matches!(&refused, ClientError::Protocol(text) if text.contains("opcode")), "{refused}");
    }

    #[test]
    fn a_subcommand_has_its_client_from_the_url_or_the_configuration() {
        let config = groundkit_core::Config::default();
        let registry = groundkit_core::Registry::default();
        let env = CliEnv {
            config: &config,
            registry: &registry,
            dictionary: &|| Err(groundkit_core::Error::Invalid("unused".into())),
            storage: &|| Err(groundkit_core::Error::Invalid("unused".into())),
            client: &|| Ok(groundkit_core::ApiClient { base_url: "http://configured/api/v1".into() }),
        };
        let command = groundkit_core::clap::Command::new("x").arg(url_arg());
        let of = |line: &[&str]| Client::for_cli(&command.clone().get_matches_from(line), &env, "groundkit-x").unwrap();
        assert_eq!(of(&["x"]).base(), "http://configured/api/v1");
        let given = of(&["x", "--url", "gds:5000"]);
        assert_eq!((given.base(), given.name()), ("http://gds:5000/api/v1", "groundkit-x"));
        assert_eq!(block_on(async { 4 }).unwrap(), 4);
    }

    #[tokio::test]
    async fn another_api_version_and_no_gds_are_refused() {
        let router = Router::new().route("/api/v1/version", get(|| async { Json(json!({"api": 2})) }));
        let other = client(served(router).await).check_version().await.unwrap_err().to_string();
        assert!(other.contains("speaks API version 1") && other.contains("speaks version 2"), "{other}");

        // A GDS without `/api/v1` says what it serves at `/api`; a server that is no GDS does not.
        let router = Router::new().route("/api", get(|| async { Json(json!({"versions": [2, 3]})) }));
        let later = client(served(router).await).check_version().await.unwrap_err().to_string();
        assert!(later.contains("speaks API version 1") && later.ends_with("speaks version [2,3]"), "{later}");
        let no_gds = client(served(Router::new()).await).check_version().await.unwrap_err().to_string();
        assert!(no_gds.ends_with("speaks version unknown"), "{no_gds}");

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let none = client(format!("http://{free}/api/v1")).get("/version", &[]).await.unwrap_err();
        assert!(
            matches!(&none, ClientError::NoServer(text) if text.starts_with("no GDS answers at http://")),
            "{none}"
        );
    }

    #[tokio::test]
    async fn the_stream_gives_records_then_live_then_lagged_and_its_end() {
        let stream = |upgrade: WebSocketUpgrade| async {
            upgrade.on_upgrade(|mut socket| async move {
                for message in [
                    json!({"type": "record", "record": {"seq": "4", "kind": "fprime.event"}}),
                    json!({"type": "later versions may add types"}),
                    json!({"type": "live", "seq": "4"}),
                    json!({"type": "lagged", "last_seq": "9"}),
                ] {
                    socket.send(Sent::Text(message.to_string().into())).await.unwrap();
                }
            })
        };
        let api = client(served(Router::new().route("/api/v1/stream", get(stream))).await);
        let mut stream = api.stream("fprime.event", Some(3)).await.unwrap();
        let record = json!({"seq": "4", "kind": "fprime.event"});
        assert_eq!(stream.next().await.unwrap(), StreamMessage::Record(record));
        assert_eq!(stream.next().await.unwrap(), StreamMessage::Live(Some(4)));
        assert_eq!(stream.next().await.unwrap(), StreamMessage::Lagged(Some(9)));
        assert!(matches!(stream.next().await, Err(ClientError::Protocol(_))));
    }
}
