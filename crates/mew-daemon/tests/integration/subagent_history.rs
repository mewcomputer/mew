use std::{sync::Arc, time::Duration};

use futures::{SinkExt, StreamExt};
use mew_agent::Agent;
use mew_daemon::DaemonServer;
use mew_hooks::NopDispatcher;
use mew_message::{
    Message as RecordedMessage, Part, PartBase, Role, TextPart, Time, ToolCallPart, ToolState,
    ToolStateCompleted, ToolTime,
};
use mew_protocol::{ClientKind, ClientMessage, ServerMessage};
use mew_provider_fake::FakeProvider;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio_tungstenite::{client_async, tungstenite::Message, WebSocketStream};

type Ws = WebSocketStream<DuplexStream>;

async fn connect(server: &DaemonServer) -> Ws {
    let (client, stream) = tokio::io::duplex(256 * 1024);
    let manager = server.session_manager.clone();
    let groups = server.groups_store.clone();
    let auto_summary = server.auto_summary_enabled.clone();
    tokio::spawn(async move {
        let _ = mew_daemon::handle_connection(stream, manager, groups, None, auto_summary).await;
    });
    client_async("ws://localhost/", client).await.unwrap().0
}

async fn send(ws: &mut Ws, msg: ClientMessage) {
    ws.send(Message::Text(mew_protocol::encode_json(&msg).unwrap()))
        .await
        .unwrap();
}

async fn recv_next(ws: &mut Ws, timeout: Duration) -> ServerMessage {
    tokio::time::timeout(timeout, async {
        loop {
            let frame = ws.next().await.unwrap().unwrap();
            if let Message::Text(text) = frame {
                return mew_protocol::decode_json::<ServerMessage>(&text).unwrap();
            }
        }
    })
    .await
    .expect("timed out waiting for daemon message")
}

async fn recv_matching(
    ws: &mut Ws,
    timeout: Duration,
    mut pred: impl FnMut(&ServerMessage) -> bool,
) -> ServerMessage {
    tokio::time::timeout(timeout, async {
        loop {
            let frame = ws.next().await.unwrap().unwrap();
            if let Message::Text(text) = frame {
                let message = mew_protocol::decode_json::<ServerMessage>(&text).unwrap();
                if pred(&message) {
                    return message;
                }
            }
        }
    })
    .await
    .expect("timed out waiting for matching daemon message")
}

fn recorded_message(child: ulid::Ulid) -> RecordedMessage {
    let id = ulid::Ulid::new();
    let base = || PartBase {
        id: ulid::Ulid::new(),
        message_id: id,
        session_id: child,
    };
    RecordedMessage {
        id,
        session_id: child,
        role: Role::Assistant,
        time: Time {
            created: 1,
            completed: Some(2),
        },
        assistant: None,
        parts: vec![
            Part::Text(TextPart {
                base: base(),
                text: "found the answer 日本語".into(),
                synthetic: false,
            }),
            Part::ToolCall(ToolCallPart {
                base: base(),
                tool_name: "bash".into(),
                call_id: "read-1".into(),
                raw_input: String::new(),
                state: ToolState::Completed(ToolStateCompleted {
                    input: serde_json::json!({"command":"cat notes.txt"}),
                    output: "recorded tool output".into(),
                    metadata: None,
                    diff: None,
                    images: vec![],
                    time: ToolTime {
                        start: 1,
                        end: Some(2),
                    },
                }),
            }),
        ],
    }
}

#[tokio::test]
async fn child_history_reads_recorded_revisions_without_switching_or_waiting_for_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let server = DaemonServer::with_session_dir(
        Arc::new(|params| {
            let session_id = params
                .session_id
                .strip_prefix("sess_")
                .and_then(|id| ulid::Ulid::from_string(id).ok());
            Ok((
                Agent::new(
                    Arc::new(FakeProvider::new(FakeProvider::text_response(
                        "parent reply",
                    ))),
                    Arc::new(NopDispatcher),
                    Some(params.writer),
                    vec![],
                    session_id,
                ),
                None,
                None,
            ))
        }),
        dir.path().to_path_buf(),
    );
    let parent = server.session_manager.create(None).await.unwrap();
    let recorded_parent = parent.agent.lock().await.session_id.to_string();
    let child = ulid::Ulid::new();
    let child_id = child.to_string();
    let mut writer = mew_session::Writer::open_subagent_at(
        dir.path(),
        &recorded_parent,
        &child_id,
        "researcher",
    )
    .await
    .unwrap();
    let original = recorded_message(child);
    writer.write_message(&original).await.unwrap();
    let mut latest = original.clone();
    let Part::Text(text) = &mut latest.parts[0] else {
        unreachable!()
    };
    text.text = "latest recorded answer 日本語".into();
    writer.write_message(&latest).await.unwrap();
    let path = writer.path().clone();
    writer.close().await.unwrap();

    let mut client = connect(&server).await;
    send(
        &mut client,
        ClientMessage::AttachSession {
            session_id: parent.id.clone(),
            client_kind: ClientKind::Unknown,
        },
    )
    .await;
    recv_matching(&mut client, Duration::from_secs(3), |m| {
        matches!(m, ServerMessage::TodosUpdated { .. })
    })
    .await;

    // A second attached client must not receive request-local transcript replies.
    let mut observer = connect(&server).await;
    send(
        &mut observer,
        ClientMessage::AttachSession {
            session_id: parent.id.clone(),
            client_kind: ClientKind::Unknown,
        },
    )
    .await;
    send(&mut observer, ClientMessage::Ping).await;
    recv_matching(&mut observer, Duration::from_secs(3), |m| {
        matches!(m, ServerMessage::Pong { .. })
    })
    .await;

    let turn = parent.turn_lock.lock().await;
    send(
        &mut client,
        ClientMessage::Prompt {
            text: "parent work".into(),
            attachments: vec![],
        },
    )
    .await;
    send(
        &mut client,
        ClientMessage::ReadSubagentHistory {
            session_id: parent.id.clone(),
            child_session_id: child_id.clone(),
            request_id: "history-1".into(),
        },
    )
    .await;
    let response = recv_matching(&mut client, Duration::from_secs(1), |message| {
        assert!(!matches!(message, ServerMessage::SessionReady { .. }));
        matches!(message, ServerMessage::SubagentHistory { .. })
    })
    .await;
    assert!(
        matches!(response, ServerMessage::SubagentHistory { session_id, child_session_id, request_id, messages, error } if session_id == parent.id && child_session_id == child_id && request_id == "history-1" && messages == vec![latest.clone()] && error.is_none())
    );
    drop(turn);
    recv_matching(&mut client, Duration::from_secs(1), |message| {
        matches!(
            message,
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::MessageEnd { .. }
            }
        )
    })
    .await;
    send(&mut observer, ClientMessage::Ping).await;
    loop {
        let message = recv_next(&mut observer, Duration::from_secs(3)).await;
        assert!(!matches!(message, ServerMessage::SubagentHistory { .. }));
        if matches!(message, ServerMessage::Pong { .. }) {
            break;
        }
    }

    // A live append may end in the middle of a UTF-8 code point or JSON object.
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .await
        .unwrap();
    file.write_all(b"{\"id\":\"").await.unwrap();
    file.flush().await.unwrap();
    send(
        &mut client,
        ClientMessage::ReadSubagentHistory {
            session_id: parent.id.clone(),
            child_session_id: child_id.clone(),
            request_id: "partial".into(),
        },
    )
    .await;
    let ServerMessage::SubagentHistory {
        request_id,
        messages,
        error,
        ..
    } = recv_matching(&mut client, Duration::from_secs(1), |m| {
        matches!(m, ServerMessage::SubagentHistory { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(request_id, "partial");
    assert_eq!(messages, vec![latest.clone()]);
    assert!(error.is_none(), "{error:?}");

    let mut complete = serde_json::to_vec(&latest).unwrap();
    complete.push(b'\n');
    let unicode = complete
        .windows("日本語".len())
        .position(|bytes| bytes == "日本語".as_bytes())
        .unwrap();
    let mut snapshot = complete.clone();
    snapshot.extend_from_slice(&complete[..unicode + 1]);
    tokio::fs::write(&path, snapshot).await.unwrap();
    send(
        &mut client,
        ClientMessage::ReadSubagentHistory {
            session_id: parent.id.clone(),
            child_session_id: child_id.clone(),
            request_id: "partial-unicode".into(),
        },
    )
    .await;
    let ServerMessage::SubagentHistory {
        messages, error, ..
    } = recv_matching(&mut client, Duration::from_secs(1), |m| {
        matches!(m, ServerMessage::SubagentHistory { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(messages, vec![latest.clone()]);
    assert!(error.is_none(), "{error:?}");

    let canonical_child = ulid::Ulid::new();
    let canonical_id = canonical_child.to_string();
    let mut writer =
        mew_session::Writer::open_subagent_at(dir.path(), &parent.id, &canonical_id, "legacy")
            .await
            .unwrap();
    let canonical = recorded_message(canonical_child);
    writer.write_message(&canonical).await.unwrap();
    writer.close().await.unwrap();
    send(
        &mut client,
        ClientMessage::ReadSubagentHistory {
            session_id: parent.id.clone(),
            child_session_id: canonical_id.clone(),
            request_id: "canonical".into(),
        },
    )
    .await;
    let ServerMessage::SubagentHistory {
        child_session_id,
        messages,
        error,
        ..
    } = recv_matching(&mut client, Duration::from_secs(1), |m| {
        matches!(m, ServerMessage::SubagentHistory { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(child_session_id, canonical_id);
    assert_eq!(messages, vec![canonical]);
    assert!(error.is_none(), "{error:?}");
}

#[tokio::test]
async fn child_history_rejects_unowned_missing_malformed_and_oversized_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let server = DaemonServer::with_session_dir(
        Arc::new(|params| {
            Ok((
                Agent::new(
                    Arc::new(FakeProvider::new(vec![])),
                    Arc::new(NopDispatcher),
                    Some(params.writer),
                    vec![],
                    None,
                ),
                None,
                None,
            ))
        }),
        dir.path().to_path_buf(),
    );
    let parent = server.session_manager.create(None).await.unwrap();
    let recorded_parent = parent.agent.lock().await.session_id.to_string();
    let child_id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_subagent_at(
        dir.path(),
        &recorded_parent,
        &child_id,
        "researcher",
    )
    .await
    .unwrap();
    let path = writer.path().clone();
    writer.close().await.unwrap();

    let mut client = connect(&server).await;
    send(
        &mut client,
        ClientMessage::AttachSession {
            session_id: parent.id.clone(),
            client_kind: ClientKind::Unknown,
        },
    )
    .await;
    recv_matching(&mut client, Duration::from_secs(3), |m| {
        matches!(m, ServerMessage::TodosUpdated { .. })
    })
    .await;

    let foreign_child = ulid::Ulid::new().to_string();
    let other_parent = ulid::Ulid::new().to_string();
    mew_session::Writer::open_subagent_at(dir.path(), &other_parent, &foreign_child, "foreign")
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    for (session, child, expected) in [
        ("another-parent", child_id.as_str(), "attached parent"),
        (parent.id.as_str(), "../../outside", "invalid child"),
        (
            parent.id.as_str(),
            "00000000000000000000000000",
            "registered child",
        ),
        (
            parent.id.as_str(),
            foreign_child.as_str(),
            "registered child",
        ),
    ] {
        send(
            &mut client,
            ClientMessage::ReadSubagentHistory {
                session_id: session.into(),
                child_session_id: child.into(),
                request_id: "invalid".into(),
            },
        )
        .await;
        let response = recv_matching(&mut client, Duration::from_secs(1), |m| {
            matches!(m, ServerMessage::SubagentHistory { .. })
        })
        .await;
        assert!(
            matches!(response, ServerMessage::SubagentHistory { session_id, child_session_id, request_id, messages, error: Some(error) } if session_id == session && child_session_id == child && request_id == "invalid" && messages.is_empty() && error.contains(expected))
        );
    }
    for (data, expected) in [
        (None, "read child transcript"),
        (
            Some(b"not valid JSON\n".as_slice()),
            "invalid child transcript record",
        ),
        (
            Some(b"not valid JSON".as_slice()),
            "invalid child transcript record",
        ),
        (
            Some(b"not valid JSON\xe7".as_slice()),
            "invalid child transcript record",
        ),
    ] {
        match data {
            Some(data) => tokio::fs::write(&path, data).await.unwrap(),
            None => tokio::fs::remove_file(&path).await.unwrap(),
        }
        send(
            &mut client,
            ClientMessage::ReadSubagentHistory {
                session_id: parent.id.clone(),
                child_session_id: child_id.clone(),
                request_id: "invalid-source".into(),
            },
        )
        .await;
        let response = recv_matching(&mut client, Duration::from_secs(1), |m| {
            matches!(m, ServerMessage::SubagentHistory { .. })
        })
        .await;
        assert!(
            matches!(response, ServerMessage::SubagentHistory { messages, error: Some(error), .. } if messages.is_empty() && error.contains(expected))
        );
    }
    let limit = 8 * 1024 * 1024;
    for (size, oversized) in [(limit + 1, true), (limit, false)] {
        let mut data = serde_json::to_vec(&recorded_message(child_id.parse().unwrap())).unwrap();
        data.resize(size - 1, b' ');
        data.push(b'\n');
        tokio::fs::write(&path, data).await.unwrap();
        send(
            &mut client,
            ClientMessage::ReadSubagentHistory {
                session_id: parent.id.clone(),
                child_session_id: child_id.clone(),
                request_id: "size-limit".into(),
            },
        )
        .await;
        let response = recv_matching(&mut client, Duration::from_secs(5), |m| {
            matches!(m, ServerMessage::SubagentHistory { .. })
        })
        .await;
        let ServerMessage::SubagentHistory {
            session_id,
            child_session_id,
            request_id,
            messages,
            error,
        } = response
        else {
            unreachable!()
        };
        assert_eq!(session_id, parent.id);
        assert_eq!(child_session_id, child_id);
        assert_eq!(request_id, "size-limit");
        if oversized {
            assert!(messages.is_empty());
            assert!(error.unwrap().contains("size limit"));
        } else {
            assert!(error.is_none());
            assert_eq!(messages.len(), 1);
        }
    }
}
