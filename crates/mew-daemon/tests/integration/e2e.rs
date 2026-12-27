//! End-to-end tests for the mew daemon.
//!
//! These tests drive `DaemonServer` over in-process `tokio::io::duplex`
//! WebSocket connections (plus an explicit Unix-socket smoke test), exercising
//! the full `ClientMessage` ↔ `ServerMessage` protocol. The agent is backed by
//! `mew-provider-fake` so we never make network calls.
//!
//! The tests use a raw WebSocket client rather than the production
//! `DaemonClient` so we can assert on the wire shape directly and so
//! connection plumbing isn't tested through itself.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::{SinkExt, StreamExt};
use mew_agent::Agent;
use mew_daemon::DaemonServer;
use mew_hooks::NopDispatcher;
use mew_message::{Finish, Tokens};
use mew_protocol::{ClientKind, ClientMessage, ServerMessage};
use mew_provider_fake::FakeProvider;
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::{client::ClientRequestBuilder, Message};
use tokio_tungstenite::{client_async, WebSocketStream};

type Ws = WebSocketStream<DuplexStream>;

#[tokio::test]
async fn selected_file_diff_is_scoped_and_does_not_load_unrelated_files() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    std::fs::write(dir.path().join("small.txt"), "hello\n").unwrap();
    std::fs::write(dir.path().join("large.txt"), vec![b'x'; 9 * 1024 * 1024]).unwrap();
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    send(
        &mut ws,
        ClientMessage::ReadSessionFileDiff {
            session_id: session_id.clone(),
            request_id: "one".into(),
            path: "small.txt".into(),
        },
    )
    .await;
    let result = recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::SessionDiff { .. } | ServerMessage::SessionDiffError { .. }
        )
    })
    .await;
    assert!(
        matches!(result, ServerMessage::SessionDiff { session_id: id, request_id, files } if id == session_id && request_id == "one" && files.len() == 1 && files[0].path == "small.txt")
    );
    send(
        &mut ws,
        ClientMessage::ReadSessionFileDiff {
            session_id: session_id.clone(),
            request_id: "two".into(),
            path: "../escape".into(),
        },
    )
    .await;
    let result = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::SessionDiffError { .. })
    })
    .await;
    assert!(
        matches!(result, ServerMessage::SessionDiffError { session_id: id, request_id, .. } if id == session_id && request_id == "two")
    );
}

#[tokio::test]
async fn git_status_lists_files_in_untracked_directories() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    std::fs::create_dir(dir.path().join("new-folder")).unwrap();
    std::fs::write(dir.path().join("new-folder/note.txt"), "new").unwrap();
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    send(
        &mut ws,
        ClientMessage::GitStatus {
            session_id,
            scoped_errors: true,
        },
    )
    .await;
    let ServerMessage::GitStatusResult { entries, .. } = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::GitStatusResult { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert!(
        entries
            .iter()
            .any(|entry| entry.path == "new-folder/note.txt"),
        "{entries:?}"
    );
}

#[tokio::test]
async fn git_status_paths_are_relative_to_the_session_workspace() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    std::fs::write(dir.path().join("nested/space.txt "), "contents").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "outside").unwrap();
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().join("nested").display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    send(
        &mut ws,
        ClientMessage::GitStatus {
            session_id: session_id.clone(),
            scoped_errors: true,
        },
    )
    .await;
    let ServerMessage::GitStatusResult { entries, .. } = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::GitStatusResult { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].path, "space.txt ");
    send(
        &mut ws,
        ClientMessage::ReadFilePreview {
            session_id,
            path: entries[0].path.clone(),
            max_bytes: None,
            scoped_errors: true,
        },
    )
    .await;
    let result = recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::FilePreview { .. } | ServerMessage::FilePreviewError { .. }
        )
    })
    .await;
    assert!(matches!(result, ServerMessage::FilePreview { content, .. } if content == "contents"));
}

#[tokio::test]
async fn git_status_reports_scoped_errors_and_preserves_legacy_errors() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    for scoped_errors in [true, false] {
        send(
            &mut ws,
            ClientMessage::GitStatus {
                session_id: session_id.clone(),
                scoped_errors,
            },
        )
        .await;
        let result = recv_one_matching(&mut ws, |m| {
            matches!(
                m,
                ServerMessage::GitStatusError { .. } | ServerMessage::Error { .. }
            )
        })
        .await;
        match result {
            ServerMessage::GitStatusError {
                session_id: id,
                error,
            } if scoped_errors => {
                assert_eq!(id, session_id);
                assert!(error.contains("git status"));
            }
            ServerMessage::Error { message } if !scoped_errors => {
                assert!(message.contains("git_status"))
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}

#[tokio::test]
async fn directory_listing_reports_scoped_and_legacy_errors() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    for scoped_errors in [true, false] {
        send(
            &mut ws,
            ClientMessage::ListDir {
                session_id: session_id.clone(),
                path: Some("missing".into()),
                scoped_errors,
            },
        )
        .await;
        let result = recv_one_matching(&mut ws, |m| {
            matches!(
                m,
                ServerMessage::DirListingError { .. } | ServerMessage::Error { .. }
            )
        })
        .await;
        match result {
            ServerMessage::DirListingError {
                session_id: id,
                path,
                error,
            } if scoped_errors => {
                assert_eq!(id, session_id);
                assert_eq!(path, "missing");
                assert!(!error.is_empty());
            }
            ServerMessage::Error { message } if !scoped_errors => {
                assert!(message.contains("list_dir"))
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}

#[tokio::test]
async fn file_previews_identify_the_session_and_report_missing_files() {
    let (dir, socket) = spawn_daemon(make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response("ok")
    })))
    .await;
    std::fs::write(dir.path().join("large.txt"), "abcdefghij").unwrap();
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some(dir.path().display().to_string()),
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    for path in ["large.txt", "missing.txt"] {
        send(
            &mut ws,
            ClientMessage::ReadFilePreview {
                session_id: session_id.clone(),
                path: path.into(),
                max_bytes: Some(4),
                scoped_errors: true,
            },
        )
        .await;
        let response = recv_one_matching(&mut ws, |m| {
            matches!(
                m,
                ServerMessage::FilePreview { .. } | ServerMessage::FilePreviewError { .. }
            )
        })
        .await;
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(
            value["type"],
            if path == "large.txt" {
                "file_preview"
            } else {
                "file_preview_error"
            }
        );
        assert_eq!(value["session_id"], session_id);
        assert_eq!(value["path"], path);
        if path == "large.txt" {
            assert_eq!(value["content"], "abcd");
            assert_eq!(value["truncated"], true);
        } else {
            assert!(value["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty()));
        }
    }
    send(
        &mut ws,
        ClientMessage::ReadFilePreview {
            session_id: session_id.clone(),
            path: "missing.txt".into(),
            max_bytes: None,
            scoped_errors: false,
        },
    )
    .await;
    let legacy = recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Error { .. } | ServerMessage::FilePreviewError { .. }
        )
    })
    .await;
    assert!(matches!(legacy, ServerMessage::Error { .. }));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("large.txt", dir.path().join("link.txt")).unwrap();
        send(
            &mut ws,
            ClientMessage::ReadFilePreview {
                session_id: session_id.clone(),
                path: "link.txt".into(),
                max_bytes: Some(4),
                scoped_errors: true,
            },
        )
        .await;
        let response =
            recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::FilePreview { .. })).await;
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["path"], "link.txt");
        assert_eq!(value["content"], "abcd");
        nix::unistd::mkfifo(
            &dir.path().join("pipe"),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        send(
            &mut ws,
            ClientMessage::ReadFilePreview {
                session_id: session_id.clone(),
                path: "pipe".into(),
                max_bytes: None,
                scoped_errors: true,
            },
        )
        .await;
        let response = recv_one_matching(&mut ws, |m| {
            matches!(m, ServerMessage::FilePreviewError { .. })
        })
        .await;
        let value = serde_json::to_value(response).unwrap();
        assert!(value["error"]
            .as_str()
            .unwrap()
            .contains("not a regular file"));
    }
}

/// Create an in-process daemon server backed by a temp session directory.
async fn spawn_daemon<F>(agent_factory: F) -> (TempDir, DaemonServer)
where
    F: Fn(mew_daemon::AgentBuildParams) -> Result<(Agent, Option<String>, Option<String>)>
        + Send
        + Sync
        + 'static,
{
    let dir = tempfile::tempdir().expect("create tempdir");
    let session_dir = dir.path().join("sessions");
    let builder: mew_daemon::AgentBuilder = Arc::new(agent_factory);
    let server = DaemonServer::with_session_dir(builder, session_dir);
    (dir, server)
}

/// Connect a WebSocket client to the daemon over an in-process duplex stream.
async fn connect(server: &DaemonServer) -> Ws {
    let (client, stream) = tokio::io::duplex(256 * 1024);
    let manager = server.session_manager.clone();
    let groups = server.groups_store.clone();
    let auto_summary = server.auto_summary_enabled.clone();
    tokio::spawn(async move {
        let _ = mew_daemon::handle_connection(stream, manager, groups, None, auto_summary).await;
    });
    let (ws, _resp) = client_async("ws://localhost/", client)
        .await
        .expect("websocket handshake");
    ws
}

/// Send a client message as a JSON text frame.
async fn send(ws: &mut Ws, msg: ClientMessage) {
    let json = mew_protocol::encode_json(&msg).expect("encode");
    ws.send(Message::Text(json)).await.expect("send frame");
}

/// Receive server messages until the predicate returns true for one, or
/// until the timeout fires (test fails).
async fn recv_until<F>(ws: &mut Ws, mut pred: F) -> Vec<ServerMessage>
where
    F: FnMut(&ServerMessage) -> bool,
{
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            panic!(
                "recv_until timed out; collected {} messages so far: {:?}",
                out.len(),
                out
            );
        }
        let remaining = deadline - now;
        let next = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("recv_until timed out")
            .expect("ws stream ended")
            .expect("ws recv error");
        let text = match next {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => panic!("ws closed by peer"),
            other => panic!("unexpected non-text frame: {:?}", other),
        };
        let parsed: ServerMessage = mew_protocol::decode_json(&text).expect("decode");
        let done = pred(&parsed);
        out.push(parsed);
        if done {
            return out;
        }
    }
}

/// Recv exactly one matching message, discarding prior messages.
async fn recv_one_matching<F>(ws: &mut Ws, pred: F) -> ServerMessage
where
    F: Fn(&ServerMessage) -> bool,
{
    let collected = recv_until(ws, pred).await;
    collected.into_iter().last().expect("at least one match")
}

/// Build an agent backed by a `FakeProvider` with no tools — just enough to
/// stream text and respond to slash commands. The `script_fn` lets each test
/// inject a specific event script per connection.
fn make_text_agent_factory(
    script_fn: Arc<dyn Fn() -> Vec<mew_provider::ProviderEvent> + Send + Sync>,
) -> impl Fn(mew_daemon::AgentBuildParams) -> Result<(Agent, Option<String>, Option<String>)>
       + Send
       + Sync
       + 'static {
    move |params: mew_daemon::AgentBuildParams| {
        let script = script_fn();
        let provider = Arc::new(FakeProvider::new(script));
        let dispatcher = Arc::new(NopDispatcher);
        let session_id: Option<mew_message::SessionId> = params
            .session_id
            .strip_prefix("sess_")
            .and_then(|s| ulid::Ulid::from_string(s).ok());
        let agent = Agent::new(
            provider,
            dispatcher,
            Some(params.writer),
            Vec::new(),
            session_id,
        );
        Ok((agent, None, None))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unix_socket_smoke_serves_session_ready() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let socket_path = dir.path().join("mew.sock");
    let socket_str = socket_path.to_string_lossy().to_string();
    let socket_for_task = socket_str.clone();
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let server = DaemonServer::with_session_dir(
        Arc::new(make_text_agent_factory(script)),
        dir.path().join("sessions"),
    );
    let task = tokio::spawn(async move {
        let _ = server.run(&socket_for_task).await;
    });
    let stream = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match UnixStream::connect(&socket_str).await {
                Ok(stream) => break stream,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("connect to daemon unix socket");
    let req = ClientRequestBuilder::new("ws://localhost/".parse().unwrap())
        .with_header("Host", "localhost")
        .with_header("Connection", "Upgrade")
        .with_header("Upgrade", "websocket")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    let (mut ws, _) = client_async(req, stream)
        .await
        .expect("websocket handshake");
    let json = mew_protocol::encode_json(&ClientMessage::NewSession {
        cwd: None,
        scratch: false,
        client_kind: ClientKind::Unknown,
    })
    .expect("encode");
    ws.send(Message::Text(json)).await.expect("send frame");
    let ready = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = ws
                .next()
                .await
                .expect("ws stream ended")
                .expect("ws recv error");
            if let Message::Text(text) = frame {
                let parsed: ServerMessage = mew_protocol::decode_json(&text).expect("decode");
                if matches!(parsed, ServerMessage::SessionReady { .. }) {
                    break parsed;
                }
            }
        }
    })
    .await
    .expect("unix socket smoke timed out");
    assert!(
        matches!(ready, ServerMessage::SessionReady { session_id, .. } if session_id.starts_with("sess_"))
    );
    task.abort();
}

#[tokio::test]
async fn new_session_reports_active_thinking_variant() {
    // A daemon whose agent has a preset thinking variant must surface it as
    // `ThinkingVariantChanged` right after `SessionReady`, so the TUI never
    // shows "no thinking" while the model is actually thinking.
    let (_dir, server) = spawn_daemon(|params| {
        let provider = Arc::new(FakeProvider::new(FakeProvider::text_response("hi")));
        let dispatcher = Arc::new(NopDispatcher);
        let mut agent = Agent::new(provider, dispatcher, Some(params.writer), Vec::new(), None);
        agent.set_active_thinking_variant(Some("high".into()));
        Ok((agent, None, None))
    })
    .await;

    let mut ws = connect(&server).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Unknown,
        },
    )
    .await;

    let msgs = recv_until(
        &mut ws,
        |m| matches!(m, ServerMessage::ThinkingVariantChanged { variant } if variant.as_deref() == Some("high")),
    )
    .await;
    assert!(
        msgs.iter()
            .any(|m| matches!(m, ServerMessage::SessionReady { .. })),
        "SessionReady must precede ThinkingVariantChanged, got: {msgs:?}"
    );
    assert!(matches!(
        msgs.last().unwrap(),
        ServerMessage::ThinkingVariantChanged { variant } if variant.as_deref() == Some("high")
    ));
}

#[tokio::test]
async fn new_session_returns_session_ready() {
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;

    let msg = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    let session_id = match msg {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };
    assert!(
        session_id.starts_with("sess_"),
        "session_id should start with sess_, got {session_id:?}"
    );
}

#[tokio::test]
async fn client_presence_contains_only_other_attached_connections() {
    async fn flush(ws: &mut Ws) -> Vec<ServerMessage> {
        send(ws, ClientMessage::Ping).await;
        recv_until(ws, |message| matches!(message, ServerMessage::Pong { .. })).await
    }

    fn peers(messages: &[ServerMessage]) -> Vec<(u64, ClientKind)> {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::ClientAttached {
                    client_id,
                    client_kind,
                } => Some((*client_id, *client_kind)),
                _ => None,
            })
            .collect()
    }

    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;
    let mut first = connect(&socket).await;
    send(
        &mut first,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let created = flush(&mut first).await;
    let session_id = created
        .iter()
        .find_map(|message| match message {
            ServerMessage::SessionReady { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .expect("the first client creates a session");
    assert!(peers(&created).is_empty(), "a lone client has no peers");

    let mut second = connect(&socket).await;
    send(
        &mut second,
        ClientMessage::AttachSession {
            session_id: session_id.clone(),
            client_kind: ClientKind::Web,
        },
    )
    .await;
    let second_peers = peers(&flush(&mut second).await);
    assert_eq!(
        second_peers.len(),
        1,
        "the joining client must not receive its own presence"
    );
    assert_eq!(second_peers[0].1, ClientKind::Desktop);
    let first_id = second_peers[0].0;
    let first_peers = peers(&flush(&mut first).await);
    assert_eq!(first_peers.len(), 1);
    assert_eq!(first_peers[0].1, ClientKind::Web);
    let second_id = first_peers[0].0;
    assert_ne!(first_id, second_id);

    first.close(None).await.unwrap();
    let detached = recv_until(&mut second, |message| {
        matches!(message, ServerMessage::ClientDetached { client_id } if *client_id == first_id)
    })
    .await;
    assert!(peers(&detached).is_empty());
    let remaining = second_peers
        .iter()
        .filter(|(client_id, _)| *client_id != first_id)
        .collect::<Vec<_>>();
    assert!(
        remaining.is_empty(),
        "disconnecting the only peer leaves no self entry"
    );

    let mut reconnected = connect(&socket).await;
    send(
        &mut reconnected,
        ClientMessage::AttachSession {
            session_id,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    assert_eq!(
        peers(&flush(&mut reconnected).await),
        [(second_id, ClientKind::Web)]
    );
    let second_updates = peers(&flush(&mut second).await);
    assert_eq!(second_updates.len(), 1);
    assert_eq!(second_updates[0].1, ClientKind::Tui);
    assert_ne!(
        second_updates[0].0, first_id,
        "reconnections have a fresh identity"
    );
    assert_ne!(second_updates[0].0, second_id);

    second.close(None).await.unwrap();
    recv_until(&mut reconnected, |message| {
        matches!(message, ServerMessage::ClientDetached { client_id } if *client_id == second_id)
    })
    .await;
    assert!(peers(&flush(&mut reconnected).await).is_empty());
    reconnected.close(None).await.unwrap();
}

#[tokio::test]
async fn switching_sessions_detaches_the_previous_session_client() {
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let first_ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let first_session_id = match first_ready {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };

    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    let messages = recv_until(&mut ws, |m| {
        matches!(m, ServerMessage::SessionReady { session_id, .. } if session_id != &first_session_id)
    })
    .await;

    assert!(
        messages
            .iter()
            .any(|message| matches!(message, ServerMessage::ClientDetached { .. })),
        "switching sessions should detach the old registration, got {messages:?}"
    );
}

#[tokio::test]
async fn new_session_in_group_persists_group_membership_before_attach() {
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::CreateGroup {
            name: "Project work".into(),
            color: None,
        },
    )
    .await;
    let groups = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::GroupsChanged { .. })
    })
    .await;
    let group_id = match groups {
        ServerMessage::GroupsChanged { groups } => groups[0].id.clone(),
        _ => unreachable!(),
    };

    send(
        &mut ws,
        ClientMessage::NewSessionInGroup {
            cwd: None,
            scratch: false,
            group_id: group_id.clone(),
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    let ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let session_id = match ready {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };

    let meta_path = dir
        .path()
        .join("sessions")
        .join(&session_id)
        .join("meta.json");
    let meta = tokio::fs::read_to_string(meta_path)
        .await
        .expect("read meta");
    assert!(meta.contains(&format!(r#""group_id": "{group_id}""#)));
}

#[tokio::test]
async fn desktop_terminal_is_owned_by_daemon_and_streams_bytes() {
    let script = Arc::new(|| FakeProvider::text_response("unused"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Desktop,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::TerminalOpen {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
            cwd: None,
        },
    )
    .await;
    let first_terminal_msg = recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::TerminalOpened { .. }
                | ServerMessage::TerminalOutput { .. }
                | ServerMessage::TerminalExited { .. }
                | ServerMessage::TerminalError { .. }
        )
    })
    .await;
    let terminal_id = match first_terminal_msg {
        ServerMessage::TerminalOpened { terminal_id, .. } => terminal_id,
        other => panic!("expected TerminalOpened first, got {other:?}"),
    };

    send(
        &mut ws,
        ClientMessage::TerminalInput {
            terminal_id: terminal_id.clone(),
            bytes: Vec::new(),
            data_base64: Some(mew_protocol::encode_terminal_bytes(
                b"printf 'daemon-wire\\n'; exit\n",
            )),
        },
    )
    .await;
    let messages = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::TerminalExited { terminal_id: id, .. } if id == &terminal_id
        )
    })
    .await;
    let output: Vec<u8> = messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::TerminalOutput {
                terminal_id: id,
                bytes,
                data_base64,
            } if id == &terminal_id => Some(mew_protocol::decode_terminal_bytes(
                bytes,
                data_base64.as_deref(),
            )),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        String::from_utf8_lossy(&output).contains("daemon-wire"),
        "terminal output was {:?}",
        String::from_utf8_lossy(&output)
    );
}

#[tokio::test]
async fn daemon_terminals_persist_across_disconnect_and_support_multiple_tabs() {
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws1 = connect(&socket).await;
    // Works without attaching a chat session first.
    send(
        &mut ws1,
        ClientMessage::TerminalOpen {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
            cwd: None,
        },
    )
    .await;
    let t1 = match recv_one_matching(&mut ws1, |m| {
        matches!(m, ServerMessage::TerminalOpened { .. })
    })
    .await
    {
        ServerMessage::TerminalOpened { terminal_id, .. } => terminal_id,
        _ => unreachable!(),
    };

    send(
        &mut ws1,
        ClientMessage::TerminalOpen {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
            cwd: None,
        },
    )
    .await;
    let t2 = match recv_one_matching(&mut ws1, |m| {
        matches!(m, ServerMessage::TerminalOpened { .. })
    })
    .await
    {
        ServerMessage::TerminalOpened { terminal_id, .. } => terminal_id,
        _ => unreachable!(),
    };
    assert_ne!(t1, t2);

    send(
        &mut ws1,
        ClientMessage::TerminalInput {
            terminal_id: t1.clone(),
            bytes: Vec::new(),
            data_base64: Some(mew_protocol::encode_terminal_bytes(
                b"printf 'persist-check\\n'\n",
            )),
        },
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // Disconnect ws1 without closing either terminal.
    drop(ws1);

    // Reconnect and verify both terminals are still listed and t1 replays output.
    let mut ws2 = connect(&socket).await;
    send(&mut ws2, ClientMessage::TerminalList).await;
    let listed = recv_one_matching(&mut ws2, |m| {
        matches!(m, ServerMessage::TerminalList { .. })
    })
    .await;
    match listed {
        ServerMessage::TerminalList { terminals } => {
            let ids: Vec<_> = terminals.iter().map(|t| t.terminal_id.as_str()).collect();
            assert!(ids.contains(&t1.as_str()), "missing t1 in {ids:?}");
            assert!(ids.contains(&t2.as_str()), "missing t2 in {ids:?}");
        }
        _ => unreachable!(),
    }

    send(
        &mut ws2,
        ClientMessage::TerminalAttach {
            terminal_id: t1.clone(),
            rows: Some(30),
            cols: Some(100),
            pixel_width: 800,
            pixel_height: 600,
        },
    )
    .await;
    let attached = recv_until(&mut ws2, |m| {
        matches!(
            m,
            ServerMessage::TerminalOutput { terminal_id, .. } if terminal_id == &t1
        )
    })
    .await;
    let replay: Vec<u8> = attached
        .iter()
        .filter_map(|m| match m {
            ServerMessage::TerminalOutput {
                terminal_id,
                bytes,
                data_base64,
            } if terminal_id == &t1 => Some(mew_protocol::decode_terminal_bytes(
                bytes,
                data_base64.as_deref(),
            )),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        String::from_utf8_lossy(&replay).contains("persist-check"),
        "expected replay marker in {:?}",
        String::from_utf8_lossy(&replay)
    );

    send(&mut ws2, ClientMessage::TerminalClose { terminal_id: t1 }).await;
    send(&mut ws2, ClientMessage::TerminalClose { terminal_id: t2 }).await;
}

#[tokio::test]
async fn desktop_new_session_is_allowed_on_local_transport() {
    let script = Arc::new(|| FakeProvider::text_response("hello"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Desktop,
        },
    )
    .await;

    let messages = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::SessionReady { .. } | ServerMessage::Error { .. }
        )
    })
    .await;
    assert!(
        messages
            .iter()
            .all(|message| !matches!(message, ServerMessage::Error { .. })),
        "local desktop session creation should not be rejected: {messages:?}"
    );
}

#[tokio::test]
async fn prompt_streams_text_response_events() {
    let script = Arc::new(|| FakeProvider::text_response("hello world"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "hi".into(),
            attachments: vec![],
        },
    )
    .await;

    // Collect until MessageEnd lands, then sanity-check the event shape.
    let events = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;

    // The fake emits PartStart + PartDelta* + PartEnd + MessageEnd.
    let has_part_start = events.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart { .. }
            }
        )
    });
    let has_deltas = events.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartDelta { .. }
            }
        )
    });
    let has_message_end = events.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd {
                    finish: Finish::Stop,
                    ..
                }
            }
        )
    });
    assert!(has_part_start, "expected PartStart in stream: {events:?}");
    assert!(has_deltas, "expected PartDelta in stream: {events:?}");
    assert!(
        has_message_end,
        "expected MessageEnd(Stop) in stream: {events:?}"
    );

    // The deltas should reassemble to "hello world".
    let reassembled: String = events
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartDelta { delta, .. },
            } => Some(delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reassembled, "hello world");
}

#[tokio::test]
async fn prompt_without_new_session_returns_error() {
    let script = Arc::new(|| FakeProvider::text_response("anything"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    // Skip NewSession; go straight to Prompt.
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "hi".into(),
            attachments: vec![],
        },
    )
    .await;

    let err = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::Error { .. })).await;
    match err {
        ServerMessage::Error { message } => {
            assert!(
                message.contains("no session"),
                "expected 'no session' error, got {message:?}"
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn setting_permissive_mode_keeps_the_session_connection_alive() {
    let script = Arc::new(|| FakeProvider::text_response("ok"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    recv_one_matching(&mut ws, |message| {
        matches!(message, ServerMessage::SessionReady { .. })
    })
    .await;

    send(
        &mut ws,
        ClientMessage::SetPermissionMode {
            mode: "permissive".into(),
        },
    )
    .await;
    recv_one_matching(&mut ws, |message| {
        matches!(message, ServerMessage::PermissionModeChanged { mode } if mode == "permissive")
    })
    .await;

    send(&mut ws, ClientMessage::Ping).await;
    let pong = recv_one_matching(&mut ws, |message| {
        matches!(message, ServerMessage::Pong { .. })
    })
    .await;
    assert!(matches!(pong, ServerMessage::Pong { .. }));
}

#[tokio::test]
async fn setting_permissive_mode_does_not_wait_for_an_active_turn() {
    let script = Arc::new(|| FakeProvider::text_response(&"x".repeat(800)));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Desktop,
        },
    )
    .await;
    recv_one_matching(&mut ws, |message| {
        matches!(message, ServerMessage::SessionReady { .. })
    })
    .await;

    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "keep working".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut ws, |message| {
        matches!(
            message,
            ServerMessage::SessionActivityChanged {
                activity: mew_protocol::SessionState::Running,
                ..
            }
        )
    })
    .await;

    send(
        &mut ws,
        ClientMessage::SetPermissionMode {
            mode: "permissive".into(),
        },
    )
    .await;
    let changed = tokio::time::timeout(
        Duration::from_millis(250),
        recv_one_matching(&mut ws, |message| {
            matches!(message, ServerMessage::PermissionModeChanged { mode } if mode == "permissive")
        }),
    )
    .await
    .expect("permission mode should update while a turn is running");
    assert!(matches!(
        changed,
        ServerMessage::PermissionModeChanged { mode } if mode == "permissive"
    ));
}

#[tokio::test]
async fn invalid_json_returns_server_error() {
    let script = Arc::new(|| FakeProvider::text_response("x"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    // Send raw garbage — not even a valid ClientMessage envelope.
    ws.send(Message::Text(r#"{"not":"a valid client message"}"#.into()))
        .await
        .expect("send raw frame");

    let err = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::Error { .. })).await;
    match err {
        ServerMessage::Error { message } => {
            assert!(
                message.contains("invalid message"),
                "expected 'invalid message' error, got {message:?}"
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn slash_command_clear_returns_slash_result() {
    let script = Arc::new(|| FakeProvider::text_response(""));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/clear".into(),
        },
    )
    .await;
    let r = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    match r {
        ServerMessage::SlashResult { text } => {
            assert!(
                text.contains("cleared"),
                "expected slash result mentioning cleared, got {text:?}"
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn slash_command_compact_returns_slash_result() {
    let script = Arc::new(|| FakeProvider::text_response(""));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    let r = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    match r {
        ServerMessage::SlashResult { text } => {
            assert!(
                text.contains("nothing to compact"),
                "expected empty compaction result, got {text:?}"
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn slash_command_compacts_and_persists_without_another_prompt() {
    let factory = make_text_agent_factory(Arc::new(|| {
        let mut events = FakeProvider::text_response("response");
        if let Some(mew_provider::ProviderEvent::MessageEnd { usage, .. }) = events.last_mut() {
            usage.input = 4200;
        }
        events
    }));
    let (dir, socket) = spawn_daemon(move |params| {
        let (mut agent, model, persona) = factory(params)?;
        agent.keep_turns = 1;
        Ok((agent, model, persona))
    })
    .await;
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    let ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let ServerMessage::SessionReady { session_id, .. } = ready else {
        unreachable!()
    };

    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "remember this".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;
    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    let events = recv_until(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    assert!(events.iter().any(|m| matches!(m, ServerMessage::SessionUsageChanged { session_id: id, context_tokens: None, .. } if id == &session_id)), "{events:?}");
    let result = events.last().unwrap();
    assert!(
        matches!(result, ServerMessage::SlashResult { text } if text.contains("compacted")),
        "{result:?}"
    );

    let transcript = tokio::fs::read_to_string(
        dir.path()
            .join("sessions")
            .join(&session_id)
            .join("session.jsonl"),
    )
    .await
    .unwrap();
    let messages: Vec<mew_message::Message> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        messages.iter().any(|message| message
            .parts
            .iter()
            .any(|part| matches!(part, mew_message::Part::Compaction(_)))),
        "no persisted compaction marker: {messages:?}"
    );
    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    let result =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    assert!(
        matches!(result, ServerMessage::SlashResult { text } if text.contains("nothing to compact"))
    );
    let after = tokio::fs::read_to_string(
        dir.path()
            .join("sessions")
            .join(&session_id)
            .join("session.jsonl"),
    )
    .await
    .unwrap();
    assert_eq!(after, transcript);
}

#[tokio::test]
async fn compaction_clears_context_meter_when_metadata_is_unavailable() {
    let factory = make_text_agent_factory(Arc::new(|| {
        let mut events = FakeProvider::text_response("response");
        if let Some(mew_provider::ProviderEvent::MessageEnd { usage, .. }) = events.last_mut() {
            usage.input = 4200;
        }
        events
    }));
    let (dir, socket) = spawn_daemon(move |params| {
        let (mut agent, model, persona) = factory(params)?;
        agent.keep_turns = 1;
        Ok((agent, model, persona))
    })
    .await;
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "hello".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::SessionUsageChanged {
                context_tokens: Some(4200),
                ..
            }
        )
    })
    .await;
    tokio::fs::remove_file(
        dir.path()
            .join("sessions")
            .join(&session_id)
            .join("meta.json"),
    )
    .await
    .unwrap();
    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    let events = recv_until(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    assert!(events.iter().any(|m| matches!(m, ServerMessage::SessionUsageChanged { session_id: id, usage, context_tokens: None } if id == &session_id && usage.input_tokens == 4200)), "{events:?}");
}

#[tokio::test]
async fn compaction_clears_context_meter_when_metadata_failed_during_turn() {
    let factory = make_text_agent_factory(Arc::new(|| {
        let mut events = FakeProvider::text_response(&"response ".repeat(20));
        if let Some(mew_provider::ProviderEvent::MessageEnd { usage, .. }) = events.last_mut() {
            usage.input = 4200;
        }
        events
    }));
    let (dir, socket) = spawn_daemon(move |params| {
        let (mut agent, model, persona) = factory(params)?;
        agent.keep_turns = 1;
        Ok((agent, model, persona))
    })
    .await;
    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await
    else {
        unreachable!()
    };
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "hello".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart { .. }
            }
        )
    })
    .await;
    tokio::fs::remove_file(
        dir.path()
            .join("sessions")
            .join(&session_id)
            .join("meta.json"),
    )
    .await
    .unwrap();
    recv_one_matching(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;
    send(
        &mut ws,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    let events = recv_until(&mut ws, |m| matches!(m, ServerMessage::SlashResult { .. })).await;
    assert!(events.iter().any(|m| matches!(m, ServerMessage::SessionUsageChanged { usage, context_tokens: None, .. } if usage.input_tokens == 4200)), "{events:?}");
}

#[tokio::test]
async fn queued_compaction_result_follows_its_session_after_switch() {
    let factory = make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response(&"response ".repeat(50))
    }));
    let (_dir, socket) = spawn_daemon(move |params| {
        let (mut agent, model, persona) = factory(params)?;
        agent.keep_turns = 1;
        Ok((agent, model, persona))
    })
    .await;
    let mut first = connect(&socket).await;
    send(
        &mut first,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } = recv_one_matching(&mut first, |m| {
        matches!(m, ServerMessage::SessionReady { .. })
    })
    .await
    else {
        unreachable!()
    };
    let mut observer = connect(&socket).await;
    send(
        &mut observer,
        ClientMessage::AttachSession {
            session_id: session_id.clone(),
            client_kind: ClientKind::Web,
        },
    )
    .await;
    recv_one_matching(&mut observer, |m| {
        matches!(m, ServerMessage::SessionReady { .. })
    })
    .await;
    send(
        &mut first,
        ClientMessage::Prompt {
            text: "hello".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut first, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart { .. }
            }
        )
    })
    .await;
    send(
        &mut first,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    send(
        &mut first,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    recv_one_matching(
        &mut first,
        |m| matches!(m, ServerMessage::SessionReady { session_id: id, .. } if id != &session_id),
    )
    .await;
    let events = recv_until(&mut observer, |m| matches!(m, ServerMessage::SessionUsageChanged { session_id: id, context_tokens: None, .. } if id == &session_id)).await;
    assert!(
        !events
            .iter()
            .any(|m| matches!(m, ServerMessage::SlashResult { .. })),
        "{events:?}"
    );
    send(&mut first, ClientMessage::Ping).await;
    let events = recv_until(&mut first, |m| matches!(m, ServerMessage::Pong { .. })).await;
    assert!(
        !events
            .iter()
            .any(|m| matches!(m, ServerMessage::SlashResult { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn compaction_does_not_answer_another_clients_slash_command() {
    let factory = make_text_agent_factory(Arc::new(|| {
        FakeProvider::text_response(&"response ".repeat(50))
    }));
    let (_dir, socket) = spawn_daemon(factory).await;
    let mut first = connect(&socket).await;
    send(
        &mut first,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Tui,
        },
    )
    .await;
    let ServerMessage::SessionReady { session_id, .. } = recv_one_matching(&mut first, |m| {
        matches!(m, ServerMessage::SessionReady { .. })
    })
    .await
    else {
        unreachable!()
    };
    let mut second = connect(&socket).await;
    send(
        &mut second,
        ClientMessage::AttachSession {
            session_id,
            client_kind: ClientKind::Web,
        },
    )
    .await;
    recv_one_matching(&mut second, |m| {
        matches!(m, ServerMessage::SessionReady { .. })
    })
    .await;
    send(
        &mut first,
        ClientMessage::Prompt {
            text: "hello".into(),
            attachments: vec![],
        },
    )
    .await;
    recv_one_matching(&mut first, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart { .. }
            }
        )
    })
    .await;
    send(
        &mut first,
        ClientMessage::SlashCommand {
            command: "/compact".into(),
        },
    )
    .await;
    send(&mut first, ClientMessage::Ping).await;
    recv_one_matching(&mut first, |m| matches!(m, ServerMessage::Pong { .. })).await;
    send(
        &mut second,
        ClientMessage::SlashCommand {
            command: "/clear".into(),
        },
    )
    .await;
    let result = recv_one_matching(&mut second, |m| {
        matches!(m, ServerMessage::SlashResult { .. })
    })
    .await;
    assert!(matches!(result, ServerMessage::SlashResult { text } if text.contains("cleared")));
}

#[tokio::test]
async fn tool_call_response_emits_tool_use_finish() {
    // The FakeProvider's `tool_call` helper produces a single ToolCall
    // followed by MessageEnd(ToolUse). The daemon must faithfully relay.
    let script = Arc::new(|| {
        FakeProvider::tool_call("bash", "call_1", serde_json::json!({"command": "ls"}))
    });
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "list files".into(),
            attachments: vec![],
        },
    )
    .await;

    let events = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd {
                    finish: Finish::ToolUse,
                    ..
                }
            }
        )
    })
    .await;

    // We should see at least one PartStart(ToolCall) carrying our tool name.
    let saw_tool_call = events.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart {
                    part: mew_message::Part::ToolCall(tc),
                }
            } if tc.tool_name == "bash"
        )
    });
    assert!(
        saw_tool_call,
        "expected PartStart(ToolCall) with tool_name=bash: {events:?}"
    );
}

#[tokio::test]
async fn multiple_sequential_prompts_each_get_session() {
    // One connection, one session, two prompts back to back. The daemon's
    // session state must reset per agent.run() — neither prompt should
    // contaminate the other.
    let script = Arc::new(|| FakeProvider::text_response("second"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    // First prompt: drain until MessageEnd.
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "first".into(),
            attachments: vec![],
        },
    )
    .await;
    let _ = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;

    // Second prompt: drain until next MessageEnd.
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "second".into(),
            attachments: vec![],
        },
    )
    .await;
    let events2 = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;
    let reassembled: String = events2
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartDelta { delta, .. },
            } => Some(delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reassembled, "second");
}

#[tokio::test]
async fn ping_returns_pong_with_version() {
    let script = Arc::new(|| FakeProvider::text_response("ok"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(&mut ws, ClientMessage::Ping).await;

    let msg = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::Pong { .. })).await;
    assert_eq!(
        serde_json::to_value(&msg).unwrap()["browser_focus_preflight"],
        true
    );
    assert_eq!(
        serde_json::to_value(&msg).unwrap()["scoped_session_failures"],
        true
    );
    match msg {
        ServerMessage::Pong { version, .. } => {
            assert!(
                !version.is_empty(),
                "version should be non-empty, got {version:?}"
            );
        }
        _ => unreachable!("expected Pong"),
    }
}

#[tokio::test]
async fn list_projects_returns_project_list() {
    let script = Arc::new(|| FakeProvider::text_response("ok"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    // Create a session with a known cwd so there's at least one project.
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some("/tmp".into()),
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;

    // Now ask for the project list.
    send(&mut ws, ClientMessage::ListProjects).await;
    let msg = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::ProjectList { .. })).await;
    match msg {
        ServerMessage::ProjectList { projects } => {
            // /tmp should appear in the list (it was used as a session cwd).
            let found = projects.iter().any(|p| p.path == "/tmp");
            assert!(found, "expected /tmp in project list, got: {:?}", projects);
        }
        _ => unreachable!("expected ProjectList"),
    }
}

#[tokio::test]
async fn new_session_with_bad_cwd_returns_error() {
    let script = Arc::new(|| FakeProvider::text_response("ok"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: Some("/nonexistent/path/that/does/not/exist".into()),
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;

    let msg = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::Error { .. })).await;
    match msg {
        ServerMessage::Error { message } => {
            assert!(
                message.contains("does not exist"),
                "expected 'does not exist' in error, got: {message}"
            );
        }
        _ => unreachable!("expected Error"),
    }
}

#[tokio::test]
async fn regenerate_title_returns_title_changed() {
    // The FakeProvider replays its script on every stream() call, so the
    // title-generation LLM call will return the same text as the prompt
    // response. We assert the SessionTitleChanged broadcast carries that text.
    let script = Arc::new(|| FakeProvider::text_response("hello world"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Unknown,
        },
    )
    .await;
    let ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let session_id = match ready {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };

    // Send a prompt so the session has a user message.
    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "tell me a joke".into(),
            attachments: vec![],
        },
    )
    .await;
    // Drain the prompt's streaming events until MessageEnd.
    let _ = recv_until(&mut ws, |m| {
        matches!(
            m,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;

    // Now request title regeneration. The FakeProvider will replay its script
    // ("hello world") for the title-generation LLM call.
    send(
        &mut ws,
        ClientMessage::RegenerateTitle {
            session_id: session_id.clone(),
        },
    )
    .await;

    // Expect a SessionTitleChanged broadcast.
    let msg = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::SessionTitleChanged { .. })
    })
    .await;
    match msg {
        ServerMessage::SessionTitleChanged {
            session_id: sid,
            title,
        } => {
            assert_eq!(sid, session_id);
            assert_eq!(title, "hello world");
        }
        _ => unreachable!("expected SessionTitleChanged"),
    }
}

#[tokio::test]
async fn usage_broadcast_and_session_list_carry_context_tokens() {
    // The provider reports the request's prompt size; the daemon must
    // surface it as the session's current context occupancy, both in the
    // turn-end usage broadcast and in the session list.
    let script = Arc::new(|| {
        let mut events = FakeProvider::text_response("hi");
        if let Some(mew_provider::ProviderEvent::MessageEnd { usage, .. }) = events.last_mut() {
            *usage = Tokens {
                input: 4_200,
                output: 30,
                ..Default::default()
            };
        }
        events
    });
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: ClientKind::Unknown,
        },
    )
    .await;
    let ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let session_id = match ready {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };

    send(
        &mut ws,
        ClientMessage::Prompt {
            text: "hi".into(),
            attachments: vec![],
        },
    )
    .await;

    let usage_msg = recv_one_matching(&mut ws, |m| {
        matches!(m, ServerMessage::SessionUsageChanged { .. })
    })
    .await;
    match usage_msg {
        ServerMessage::SessionUsageChanged {
            session_id: sid,
            usage,
            context_tokens,
        } => {
            assert_eq!(sid, session_id);
            assert_eq!(usage.input_tokens, 4_200);
            assert_eq!(
                context_tokens,
                Some(4_200),
                "turn-end broadcast must carry the current context size"
            );
        }
        _ => unreachable!(),
    }

    send(&mut ws, ClientMessage::ListSessions).await;
    let list = recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionList { .. })).await;
    match list {
        ServerMessage::SessionList { sessions } => {
            let info = sessions
                .iter()
                .find(|s| s.session_id == session_id)
                .expect("active session must be listed");
            assert_eq!(
                info.context_tokens,
                Some(4_200),
                "session list must carry the current context size"
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn back_to_back_enqueue_messages_serialize_without_dropping_second() {
    let script = Arc::new(|| FakeProvider::text_response("ok"));
    let (_dir, socket) = spawn_daemon(make_text_agent_factory(script)).await;

    let mut ws = connect(&socket).await;
    send(
        &mut ws,
        ClientMessage::NewSession {
            cwd: None,
            scratch: false,
            client_kind: mew_protocol::ClientKind::Desktop,
        },
    )
    .await;
    let ready =
        recv_one_matching(&mut ws, |m| matches!(m, ServerMessage::SessionReady { .. })).await;
    let session_id = match ready {
        ServerMessage::SessionReady { session_id, .. } => session_id,
        _ => unreachable!(),
    };

    // Send two EnqueueMessage frames back-to-back on an idle session.
    send(
        &mut ws,
        ClientMessage::EnqueueMessage {
            session_id: session_id.clone(),
            request_id: "enq-1".into(),
            text: "first".into(),
            attachments: Vec::new(),
            mode: mew_protocol::QueueMode::FollowUp,
        },
    )
    .await;
    send(
        &mut ws,
        ClientMessage::EnqueueMessage {
            session_id: session_id.clone(),
            request_id: "enq-2".into(),
            text: "second".into(),
            attachments: Vec::new(),
            mode: mew_protocol::QueueMode::FollowUp,
        },
    )
    .await;

    // Wait until both "first" and "second" UserMessage echoes have arrived.
    let mut seen_first = false;
    let mut seen_second = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !(seen_first && seen_second) {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .expect("timed out waiting for both enqueued messages");
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("ws read timed out")
            .expect("ws closed")
            .expect("ws error");
        if let Message::Text(text) = frame {
            if let Ok(ServerMessage::UserMessage { text, .. }) = mew_protocol::decode_json(&text) {
                if text == "first" {
                    seen_first = true;
                } else if text == "second" {
                    seen_second = true;
                }
            }
        }
    }
    assert!(seen_first && seen_second);
}
