//! TCP/WS listener security tests for `mew-daemon`.
//!
//! Protocol behavior is covered in `e2e.rs` and `concurrency.rs`. These tests
//! exercise the TCP listener's transport-level security checks.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use mew_agent::Agent;
use mew_daemon::DaemonServer;
use mew_hooks::NopDispatcher;
use mew_protocol::{ClientMessage, ServerMessage};
use mew_provider_fake::FakeProvider;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::{client::ClientRequestBuilder, Message};
use tokio_tungstenite::{client_async, WebSocketStream};

type Ws = WebSocketStream<TcpStream>;

async fn spawn_daemon_tcp() -> SocketAddr {
    // Bind a kernel-assigned port (port 0) so multiple test runs don't
    // collide.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener); // release; the daemon re-binds

    let dir = tempfile::tempdir().expect("tempdir");
    let session_dir = dir.path().join("sessions");
    // Leak the TempDir so it outlives this function — the daemon task holds
    // no reference to it, but the session files must persist for the test
    // duration. The process exits after the test anyway.
    std::mem::forget(dir);
    let builder: mew_daemon::AgentBuilder = Arc::new(|params: mew_daemon::AgentBuildParams| {
        let provider = Arc::new(FakeProvider::new(FakeProvider::text_response("hi")));
        let dispatcher = Arc::new(NopDispatcher);
        let session_id: Option<mew_message::SessionId> = params
            .session_id
            .strip_prefix("sess_")
            .and_then(|s| ulid::Ulid::from_string(s).ok());
        Ok((
            Agent::new(
                provider,
                dispatcher,
                Some(params.writer),
                Vec::new(),
                session_id,
            ),
            None,
            None,
        ))
    });
    let server = DaemonServer::with_session_dir(builder, session_dir);
    tokio::spawn(async move {
        let _ = server.run_tcp(addr).await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    addr
}

async fn connect_tcp(addr: SocketAddr) -> Ws {
    let token = mew_protocol::local_auth::read_local_tcp_token(addr.port())
        .expect("local tcp bearer token file must exist");
    let stream = TcpStream::connect(addr).await.expect("tcp connect");
    let req = ClientRequestBuilder::new(format!("ws://{addr}/").parse().unwrap())
        .with_header("Host", format!("{addr}"))
        .with_header("Authorization", format!("Bearer {token}"))
        .with_header("Connection", "Upgrade")
        .with_header("Upgrade", "websocket")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    let (ws, _) = client_async(req, stream).await.expect("ws handshake");
    ws
}

#[tokio::test]
async fn native_tcp_listener_requires_browser_clients_to_use_a_host_relay() {
    let addr = spawn_daemon_tcp().await;
    let stream = TcpStream::connect(addr).await.unwrap();
    let request = ClientRequestBuilder::new(format!("ws://{addr}/").parse().unwrap())
        .with_header("Origin", format!("http://{addr}"));
    let result = client_async(request, stream).await;
    assert!(matches!(
        result,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status() == 403
    ));

    // Missing bearer token is rejected with 401.
    let unauth_stream = TcpStream::connect(addr).await.unwrap();
    let unauth_req = ClientRequestBuilder::new(format!("ws://{addr}/").parse().unwrap())
        .with_header("Host", format!("{addr}"));
    let unauth_res = client_async(unauth_req, unauth_stream).await;
    assert!(matches!(
        unauth_res,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status() == 401
    ));

    // Wrong bearer token is rejected with 401.
    let wrong_stream = TcpStream::connect(addr).await.unwrap();
    let wrong_req = ClientRequestBuilder::new(format!("ws://{addr}/").parse().unwrap())
        .with_header("Host", format!("{addr}"))
        .with_header("Authorization", "Bearer wrong-token");
    let wrong_res = client_async(wrong_req, wrong_stream).await;
    assert!(matches!(
        wrong_res,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status() == 401
    ));

    let mut native = connect_tcp(addr).await;
    send(&mut native, ClientMessage::Ping).await;
    assert!(recv_until(&mut native, |message| matches!(
        message,
        ServerMessage::Pong { .. }
    ))
    .await
    .iter()
    .any(|message| matches!(message, ServerMessage::Pong { .. })));
}

async fn send(ws: &mut Ws, msg: ClientMessage) {
    let json = mew_protocol::encode_json(&msg).expect("encode");
    ws.send(Message::Text(json)).await.expect("send");
}

async fn recv_until<F>(ws: &mut Ws, mut pred: F) -> Vec<ServerMessage>
where
    F: FnMut(&ServerMessage) -> bool,
{
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            panic!("recv_until timed out; collected {out:?}");
        }
        let remaining = deadline - now;
        let next = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("recv timed out")
            .expect("ws ended")
            .expect("ws err");
        let text = match next {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => return out,
            _ => continue,
        };
        let parsed: ServerMessage = mew_protocol::decode_json(&text).expect("decode");
        let done = pred(&parsed);
        out.push(parsed);
        if done {
            return out;
        }
    }
}

#[tokio::test]
async fn local_transport_rejects_remote_hello() {
    let addr = spawn_daemon_tcp().await;
    let mut ws = connect_tcp(addr).await;
    send(
        &mut ws,
        ClientMessage::RemoteHello {
            token: None,
            device_name: "local client".into(),
        },
    )
    .await;
    let messages = recv_until(&mut ws, |message| {
        matches!(message, ServerMessage::Error { .. })
    })
    .await;
    assert!(matches!(
        messages.last(),
        Some(ServerMessage::Error { message })
            if message == "remote authentication is only available over iroh"
    ));
}
