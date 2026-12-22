//! The public API of a running GDS (`/api/v1`), as the command-line tools use it: requests, the record
//! stream, and errors that say whether the GDS was reached and what it answered.

use futures_util::StreamExt;
use groundkit_core::clap::{Arg, ArgMatches};
use groundkit_core::serde_json::{self, Value};
use groundkit_core::{CliEnv, Dictionary};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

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

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

fn protocol(what: &str, error: impl std::fmt::Display) -> ClientError {
    ClientError::Protocol(format!("{what}: {error}"))
}

/// A sequence number: the API writes them as text, being 64-bit.
pub fn seq(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

/// The address of the API from a `--url`: the scheme and `/api/v1` may be left out.
pub fn base_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let url = if url.contains("://") { url.to_string() } else { format!("http://{url}") };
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
}

impl Client {
    /// `base` ends in `/api/v1`; `name` is what the GDS records with what this client sends.
    pub fn new(base: String, name: String) -> Client {
        // No connection is kept between requests: one kept across a restart of the GDS fails the
        // next request, and one made on another runtime is never answered.
        let http = reqwest::Client::builder().pool_max_idle_per_host(0).build().unwrap_or_default();
        Client { base, http, name }
    }

    /// The client of a subcommand: of the GDS at `--url` (`url_arg`), else at the configured `--bind`.
    pub fn for_cli(args: &ArgMatches, env: &CliEnv, name: &str) -> groundkit_core::Result<Client> {
        let base = match args.try_get_one::<String>("url").ok().flatten() {
            Some(url) => base_url(url),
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
        let request = request.header("x-groundkit-client", &self.name).timeout(Duration::from_secs(30));
        let response = request.send().await.map_err(|e| match e.is_connect() {
            true => ClientError::NoServer(format!("no GDS answers at {}: {e}", self.base)),
            false => protocol(&format!("the GDS at {} did not answer", self.base), e),
        })?;
        let status = response.status();
        let body = response.bytes().await.map_err(|e| protocol("the answer of the GDS was cut", e))?;
        if status.is_success() {
            return Ok(body.to_vec());
        }
        let error = &serde_json::from_slice::<Value>(&body).unwrap_or_default()["error"];
        let text = |name: &str, otherwise: &str| error[name].as_str().unwrap_or(otherwise).to_string();
        Err(ClientError::Status { status, code: text("code", "error"), message: text("message", "no message") })
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value> {
        let body = self.answer(request).await?;
        serde_json::from_slice(&body).map_err(|e| protocol("the answer of the GDS is not JSON", e))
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

    /// A request whose body is not JSON (a file to uplink), or empty.
    pub async fn post_bytes(&self, path: &str, query: &[(&str, &str)], body: Vec<u8>) -> Result<Value> {
        self.json(self.http.post(self.url(path)).query(query).body(body)).await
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
        let (socket, _) =
            tokio_tungstenite::connect_async(&url).await.map_err(|e| protocol(&format!("no stream at {url}"), e))?;
        Ok(Stream(socket))
    }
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

pub struct Stream(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>);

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
    use groundkit_core::axum::routing::get;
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

    #[test]
    fn the_address_may_leave_out_scheme_and_path() {
        assert_eq!(base_url("127.0.0.1:5000"), "http://127.0.0.1:5000/api/v1");
        assert_eq!(base_url("http://gds:5000/"), "http://gds:5000/api/v1");
        assert_eq!(base_url("https://gds/api/v1"), "https://gds/api/v1");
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
