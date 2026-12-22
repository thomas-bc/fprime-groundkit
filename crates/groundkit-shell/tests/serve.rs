//! What `serve` does with the connections themselves: a client that sends no request is not kept,
//! no more than a set number are served at once, and streams leave some of them to requests.

use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_shell::Limits;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A server with these limits.
async fn start(limits: Limits) -> (FakeGds, String) {
    let gds = FakeGds::start(&[], empty_dictionary()).await.unwrap();
    let listener = groundkit_shell::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(groundkit_shell::serve(gds.core.clone(), listener, limits, std::future::pending()));
    (gds, address)
}

/// Everything the server sends until it closes the connection.
async fn until_closed(mut connection: TcpStream) -> String {
    let mut answer = String::new();
    let closed = tokio::time::timeout(Duration::from_secs(20), connection.read_to_string(&mut answer)).await;
    closed.expect("the server keeps the connection open").unwrap();
    answer
}

#[tokio::test]
async fn a_connection_that_sends_no_whole_request_is_closed() {
    let (_gds, address) = start(Limits { read: Duration::from_millis(300), ..Limits::default() }).await;
    let mut slow = TcpStream::connect(&address).await.unwrap();
    slow.write_all(b"GET /api/v1/version HTTP/1.1\r\nHost: localhost\r\nX-Slow: ").await.unwrap();
    assert!(!until_closed(slow).await.contains("200 OK"));
    // Also one that has been answered and sends no next request.
    let mut idle = TcpStream::connect(&address).await.unwrap();
    idle.write_all(b"GET /api/v1/version HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    assert!(until_closed(idle).await.starts_with("HTTP/1.1 200 OK"));
    // Also one whose body stops arriving: the request ends as an error.
    let mut stalled = TcpStream::connect(&address).await.unwrap();
    let header = "POST /api/v1/link HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n";
    stalled.write_all(format!("{header}Content-Length: 17\r\n\r\n{{\"enabled\"").as_bytes()).await.unwrap();
    let answer = until_closed(stalled).await;
    assert!(answer.starts_with("HTTP/1.1 400") && answer.contains("stopped arriving"), "{answer}");
}

#[tokio::test]
async fn a_connection_kept_open_without_a_request_is_closed_when_the_server_stops() {
    let gds = FakeGds::start(&[], empty_dictionary()).await.unwrap();
    let listener = groundkit_shell::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let shutdown = async { drop(stopped.await) };
    let served = tokio::spawn(groundkit_shell::serve(gds.core.clone(), listener, Limits::default(), shutdown));
    let mut idle = TcpStream::connect(&address).await.unwrap();
    idle.write_all(b"GET /api/v1/version HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"}") {
        assert_ne!(idle.read_buf(&mut answer).await.unwrap(), 0, "closed before the server stops");
    }
    stop.send(()).unwrap();
    // At once: the server does not wait for the next request, nor for the time it gives connections to end.
    let closed = tokio::time::timeout(Duration::from_secs(1), until_closed(idle));
    assert_eq!(closed.await.expect("the connection stays open"), "");
    tokio::time::timeout(Duration::from_secs(20), served).await.expect("the server does not stop").unwrap().unwrap();
}

#[tokio::test]
async fn only_http_1_is_spoken() {
    let (_gds, address) = start(Limits::default()).await;
    let mut other = TcpStream::connect(&address).await.unwrap();
    other.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await.unwrap();
    assert!(!until_closed(other).await.contains("200"));
}

#[tokio::test]
async fn streams_over_their_limit_are_refused_and_leave_connections_to_requests() {
    let (gds, address) = start(Limits { connections: 3, streams: 2, ..Limits::default() }).await;
    let stream = || tokio_tungstenite::connect_async(format!("ws://{address}/api/v1/stream"));
    let (first, _second) = (stream().await.unwrap().0, stream().await.unwrap().0);
    let refused = stream().await.unwrap_err();
    assert!(
        matches!(&refused, tokio_tungstenite::tungstenite::Error::Http(answer) if answer.status() == 503),
        "{refused}"
    );
    assert_eq!(reqwest::get(format!("http://{address}/api/v1/version")).await.unwrap().status(), 200);
    // The operator is told: the refusal is counted and is a warning of the status.
    let status = gds.core.status.snapshot();
    assert_eq!(status["counters"]["streams_refused"], 1, "{status}");
    assert!(status["warnings"].to_string().contains("too many record streams"), "{status}");
    // A stream that ended gives its place to the next.
    drop(first);
    let again = async {
        while stream().await.is_err() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), again).await.expect("no stream after one ended");
}

#[tokio::test]
async fn a_connection_over_the_limit_waits_for_one_to_end() {
    let (_gds, address) = start(Limits { connections: 2, streams: 2, ..Limits::default() }).await;
    // Two streams: connections that stay open for as long as the client wants.
    let stream =
        || async { tokio_tungstenite::connect_async(format!("ws://{address}/api/v1/stream")).await.unwrap().0 };
    let (first, _second) = (stream().await, stream().await);
    let request = reqwest::get(format!("http://{address}/api/v1/version"));
    let mut third = tokio::spawn(request);
    let waiting = tokio::time::timeout(Duration::from_millis(500), &mut third).await;
    assert!(waiting.is_err(), "a third connection was served beside two");
    drop(first);
    assert_eq!(third.await.unwrap().unwrap().status(), 200);
}
