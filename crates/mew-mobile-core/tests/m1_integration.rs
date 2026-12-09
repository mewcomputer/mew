//! M1 integration test: MobileCore connects to daemon, events arrive via
//! CoreListener, full round-trip including streaming text.
//!
//! Unlike the M0 spike (which tests the raw transport path), this test
//! exercises MobileCore::connect() and verifies CoreEvents are emitted
//! through the listener to Swift would receive them.

#![cfg(feature = "test-harness")]

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use mew_daemon::iroh_transport::{MewIrohHandler, NodeIdAllowlist, MEW_ALPN};
use mew_daemon::DaemonServer;
use mew_hooks::NopDispatcher;
use mew_mobile_core::{CoreEvent, CoreListener, MobileCore};
use mew_provider_fake::FakeProvider;
use std::sync::Mutex as StdMutex;

/// A test listener that collects all events into a shared Vec.
/// Uses Arc internally so the test can retain access after set_listener.
struct TestListener {
    events: Arc<StdMutex<Vec<CoreEvent>>>,
}

impl TestListener {
    fn new() -> (Self, Arc<StdMutex<Vec<CoreEvent>>>) {
        let events = Arc::new(StdMutex::new(Vec::new()));
        (
            Self {
                events: events.clone(),
            },
            events,
        )
    }
}

impl CoreListener for TestListener {
    fn on_event(&self, event: CoreEvent) {
        self.events.lock().unwrap().push(event);
    }
}

fn fake_builder() -> mew_daemon::AgentBuilder {
    Arc::new(|params: mew_daemon::AgentBuildParams| {
        use mew_message::SessionId;
        let provider = Arc::new(FakeProvider::new(FakeProvider::text_response(
            "hello from mobile core M1",
        )));
        let dispatcher = Arc::new(NopDispatcher);
        let session_id: Option<SessionId> = params
            .session_id
            .strip_prefix("sess_")
            .and_then(|s| ulid::Ulid::from_string(s).ok());
        Ok((
            {
                let mut a = mew_agent::Agent::new(
                    provider,
                    dispatcher,
                    Some(params.writer),
                    Vec::new(),
                    session_id,
                );
                a.set_model_info("fake", "fake");
                a
            },
            Some("fake".to_string()),
            Some("fake".to_string()),
        ))
    })
}

/// Wait until the events Vec contains at least one event matching the predicate.
/// Times out after `timeout_secs` with a panic showing all events received.
fn wait_for_event(
    events: &Arc<StdMutex<Vec<CoreEvent>>>,
    timeout_secs: u64,
    pred: impl Fn(&CoreEvent) -> bool,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        {
            let evs = events.lock().unwrap();
            if evs.iter().any(&pred) {
                return;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let evs = events.lock().unwrap();
            panic!(
                "wait_for_event timed out after {}s; {} events received: {:?}",
                timeout_secs,
                evs.len(),
                evs
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Count events matching a predicate.
fn count_events(
    events: &Arc<StdMutex<Vec<CoreEvent>>>,
    pred: impl Fn(&CoreEvent) -> bool,
) -> usize {
    events.lock().unwrap().iter().filter(|e| pred(e)).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn mobile_core_emits_events_through_listener() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let session_dir = dir.path().join("sessions");
    let allowlist_path = dir.path().join("authorized_nodes.json");
    let core_data_dir = dir.path().join("mobile-core");

    let allowlist = Arc::new(NodeIdAllowlist::new(allowlist_path.clone()));

    // Start the daemon.
    let server = DaemonServer::with_session_dir(fake_builder(), session_dir.clone());
    let handler = MewIrohHandler {
        allowlist: allowlist.clone(),
        session_manager: server.session_manager.clone(),
        groups_store: server.groups_store.clone(),
        thinking_setter: None,
        auto_summary_enabled: server.auto_summary_enabled.clone(),
        remote_scope: None,
        remote_token: None,
        remote_store: None,
    };

    let daemon_endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .alpns(vec![MEW_ALPN.to_vec()])
        .bind()
        .await?;
    let _ = tokio::time::timeout(Duration::from_secs(15), daemon_endpoint.online()).await;
    let daemon_node_id = daemon_endpoint.id().to_string();

    let router = iroh::protocol::Router::builder(daemon_endpoint.clone())
        .accept(MEW_ALPN, handler)
        .spawn();

    // Create the mobile core.
    let phone_key = iroh::SecretKey::generate();
    let core = MobileCore::new(
        phone_key.to_bytes().to_vec(),
        core_data_dir.to_str().unwrap().into(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Pre-authorize the phone in the allowlist.
    allowlist.add(&core.node_id())?;

    // Set up the listener — retain the shared events Arc.
    let (listener, events) = TestListener::new();
    core.set_listener(Arc::new(listener));

    // Add the daemon and connect.
    let daemon_id = core.add_daemon(daemon_node_id, "Test Daemon".into());
    core.connect(daemon_id.clone());

    // Wait for DaemonStatusChanged(Connected).
    wait_for_event(&events, 20, |e| {
        matches!(
            e,
            CoreEvent::DaemonStatusChanged {
                status: mew_mobile_core::DaemonStatus::Connected,
                ..
            }
        )
    });
    println!("✓ Received DaemonStatusChanged(Connected)");

    // Wait for DaemonVersion (from Ping/Pong).
    wait_for_event(&events, 10, |e| {
        matches!(e, CoreEvent::DaemonVersion { .. })
    });
    println!("✓ Received DaemonVersion (Pong)");

    // Create a new session.
    core.new_session(daemon_id.clone(), None, false);

    // Wait for SessionReloaded.
    wait_for_event(&events, 10, |e| {
        matches!(e, CoreEvent::SessionReloaded { .. })
    });
    println!("✓ Received SessionReloaded (SessionReady)");
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, CoreEvent::SessionCreated { .. })),
        "a real NewSession acknowledgment must identify creation independently of history reloads"
    );

    // Send a prompt.
    core.prompt(daemon_id.clone(), "hello from M1 test".into());

    // Wait for ProviderMessageEnded (the fake provider streams "hello from mobile core M1").
    wait_for_event(&events, 15, |e| {
        matches!(e, CoreEvent::ProviderMessageEnded { .. })
    });
    println!("✓ Received ProviderMessageEnded (streaming complete)");

    // Verify we got TextDelta events (streaming text).
    let delta_count = count_events(&events, |e| matches!(e, CoreEvent::TextDelta { .. }));
    assert!(
        delta_count > 0,
        "should have received at least one TextDelta"
    );
    println!("✓ Received {delta_count} TextDelta event(s)");

    // Verify snapshot has the session.
    let snapshot = core
        .snapshot(daemon_id.clone())
        .expect("snapshot should exist");
    assert!(
        snapshot
            .sessions
            .first()
            .map(|s| !s.messages.is_empty())
            .unwrap_or(false),
        "snapshot should have messages"
    );
    println!(
        "✓ Snapshot has {} message(s)",
        snapshot
            .sessions
            .first()
            .map(|s| s.messages.len())
            .unwrap_or(0)
    );

    // Verify daemon version is in snapshot.
    assert!(
        snapshot.daemon_version.is_some(),
        "snapshot should have daemon version"
    );
    assert!(
        snapshot.current_model.is_some(),
        "snapshot should have current_model"
    );
    assert!(
        snapshot.current_provider.is_some(),
        "snapshot should have current_provider"
    );
    assert!(
        snapshot.permission_mode.is_some(),
        "snapshot should have permission_mode"
    );
    assert!(
        snapshot
            .sessions
            .first()
            .is_some_and(|session| session.turns >= 1),
        "snapshot session should record completed turns"
    );

    // Verify SetPermissionMode and SlashCommand round-trips through the listener.
    core.set_permission_mode(daemon_id.clone(), "standard".into());
    wait_for_event(&events, 10, |e| {
        matches!(
            e,
            CoreEvent::PermissionModeChanged { ref mode, .. } if mode == "standard"
        )
    });
    core.slash_command(daemon_id.clone(), "/clear".into());
    wait_for_event(
        &events,
        15,
        |e| matches!(e, CoreEvent::SlashResult { ref text, .. } if !text.is_empty()),
    );

    // Verify the events vec has the right shape.
    let (has_connected, has_version, has_reloaded, has_turn_ended, has_model) = {
        let evs = events.lock().unwrap();
        let has_connected = evs.iter().any(|e| {
            matches!(
                e,
                CoreEvent::DaemonStatusChanged {
                    status: mew_mobile_core::DaemonStatus::Connected,
                    ..
                }
            )
        });
        let has_version = evs
            .iter()
            .any(|e| matches!(e, CoreEvent::DaemonVersion { .. }));
        let has_reloaded = evs
            .iter()
            .any(|e| matches!(e, CoreEvent::SessionReloaded { .. }));
        let has_turn_ended = evs
            .iter()
            .any(|e| matches!(e, CoreEvent::ProviderMessageEnded { .. }));
        let has_model = evs
            .iter()
            .any(|e| matches!(e, CoreEvent::ModelSwitched { .. }));
        (
            has_connected,
            has_version,
            has_reloaded,
            has_turn_ended,
            has_model,
        )
    };
    assert!(
        has_connected && has_version && has_reloaded && has_turn_ended && has_model,
        "expected all key events"
    );

    let _ = router.shutdown().await;
    Ok(())
}

/// Helper: spin up a daemon + mobile core + listener, return everything
/// needed for sub-tests. Reduces boilerplate per test.
struct Harness {
    core: MobileCore,
    daemon_id: mew_mobile_core::DaemonId,
    events: Arc<StdMutex<Vec<CoreEvent>>>,
    _dir: tempfile::TempDir,
    router: iroh::protocol::Router,
    daemon_key: iroh::SecretKey,
    server: DaemonServer,
    allowlist: Arc<NodeIdAllowlist>,
}

impl Harness {
    async fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let session_dir = dir.path().join("sessions");
        let allowlist_path = dir.path().join("authorized_nodes.json");
        let core_data_dir = dir.path().join("mobile-core");

        let allowlist = Arc::new(NodeIdAllowlist::new(allowlist_path.clone()));
        let server = DaemonServer::with_session_dir(fake_builder(), session_dir.clone());
        let handler = MewIrohHandler {
            allowlist: allowlist.clone(),
            session_manager: server.session_manager.clone(),
            groups_store: server.groups_store.clone(),
            thinking_setter: None,
            auto_summary_enabled: server.auto_summary_enabled.clone(),
            remote_scope: None,
            remote_token: None,
            remote_store: None,
        };

        let daemon_key = iroh::SecretKey::generate();
        let daemon_endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .secret_key(daemon_key.clone())
            .alpns(vec![MEW_ALPN.to_vec()])
            .bind()
            .await?;
        let _ = tokio::time::timeout(Duration::from_secs(15), daemon_endpoint.online()).await;
        let daemon_node_id = daemon_endpoint.id().to_string();

        let router = iroh::protocol::Router::builder(daemon_endpoint.clone())
            .accept(MEW_ALPN, handler)
            .spawn();

        let phone_key = iroh::SecretKey::generate();
        let core = MobileCore::new(
            phone_key.to_bytes().to_vec(),
            core_data_dir.to_str().unwrap().into(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

        allowlist.add(&core.node_id())?;

        let (listener, events) = TestListener::new();
        core.set_listener(Arc::new(listener));

        let daemon_id = core.add_daemon(daemon_node_id, "Test Daemon".into());
        core.connect(daemon_id.clone());

        // Wait for connection.
        wait_for_event(&events, 20, |e| {
            matches!(
                e,
                CoreEvent::DaemonStatusChanged {
                    status: mew_mobile_core::DaemonStatus::Connected,
                    ..
                }
            )
        });

        // Create a session and wait for it to be ready.
        core.new_session(daemon_id.clone(), None, false);
        wait_for_event(&events, 10, |e| {
            matches!(e, CoreEvent::SessionReloaded { .. })
        });

        Ok(Self {
            core,
            daemon_id,
            events,
            _dir: dir,
            router,
            daemon_key,
            server,
            allowlist,
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_replays_the_confirmed_session_and_disconnect_stops_retries() -> Result<()> {
    let h = Harness::new().await?;
    let session_id = h
        .core
        .snapshot(h.daemon_id.clone())
        .unwrap()
        .attached_session
        .unwrap();
    h.core.connect(h.daemon_id.clone());
    assert!(h
        .core
        .prompt(h.daemon_id.clone(), "before reconnect".into()));
    wait_for_event(&h.events, 15, |e| {
        matches!(e, CoreEvent::SessionActivityChanged { running: false, .. })
    });
    h.events.lock().unwrap().clear();
    h.router.shutdown().await?;
    wait_for_event(&h.events, 15, |e| {
        matches!(
            e,
            CoreEvent::DaemonStatusChanged {
                status: mew_mobile_core::DaemonStatus::Backoff { .. },
                ..
            }
        )
    });
    assert!(!h.core.prompt(h.daemon_id.clone(), "offline".into()));
    assert!(h
        .core
        .snapshot(h.daemon_id.clone())
        .unwrap()
        .attached_session
        .is_none());
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(h.daemon_key)
        .alpns(vec![MEW_ALPN.to_vec()])
        .bind()
        .await?;
    let _ = tokio::time::timeout(Duration::from_secs(15), endpoint.online()).await;
    let router = iroh::protocol::Router::builder(endpoint)
        .accept(
            MEW_ALPN,
            MewIrohHandler {
                allowlist: h.allowlist,
                session_manager: h.server.session_manager,
                groups_store: h.server.groups_store,
                thinking_setter: None,
                auto_summary_enabled: h.server.auto_summary_enabled,
                remote_scope: None,
                remote_token: None,
                remote_store: None,
            },
        )
        .spawn();
    wait_for_event(
        &h.events,
        60,
        |e| matches!(e, CoreEvent::SessionReloaded { session_id: id, .. } if id == &session_id),
    );
    assert_eq!(
        h.core
            .snapshot(h.daemon_id.clone())
            .unwrap()
            .attached_session
            .as_deref(),
        Some(session_id.as_str())
    );
    assert!(h.core.prompt(h.daemon_id.clone(), "after reconnect".into()));
    wait_for_event(&h.events, 15, |e| {
        matches!(e, CoreEvent::ProviderMessageEnded { .. })
    });
    h.core.disconnect(h.daemon_id.clone());
    assert!(h.core.snapshot(h.daemon_id.clone()).is_none());
    assert!(matches!(
        h.events.lock().unwrap().last(),
        Some(CoreEvent::DaemonStatusChanged {
            status: mew_mobile_core::DaemonStatus::Disconnected,
            ..
        })
    ));
    router.shutdown().await?;
    Ok(())
}

/// Pairing with a single-use invite registers the phone and then drops the
/// consumed credential, so the next connection authorizes through the daemon's
/// paired-device record instead of replaying a token the daemon deleted.
#[tokio::test(flavor = "multi_thread")]
async fn pairing_with_an_invite_clears_the_consumed_credential() -> Result<()> {
    use mew_daemon::remote::{RemoteAccessStore, RemoteMode};
    use mew_protocol::RemoteScope;

    let dir = tempfile::tempdir()?;
    let core_data_dir = dir.path().join("mobile-core");
    let allowlist = Arc::new(NodeIdAllowlist::new(
        dir.path().join("authorized_nodes.json"),
    ));
    let server = DaemonServer::with_session_dir(fake_builder(), dir.path().join("sessions"));

    let store = Arc::new(RemoteAccessStore::new(dir.path().join("remote.json")));
    store.set_hosting(true, RemoteMode::Daemon, None)?;
    let invite = store.create_pairing(RemoteScope::Control, mew_daemon::remote::unix_now(), 300)?;

    let handler = MewIrohHandler {
        allowlist,
        session_manager: server.session_manager.clone(),
        groups_store: server.groups_store.clone(),
        thinking_setter: None,
        auto_summary_enabled: server.auto_summary_enabled.clone(),
        remote_scope: Some(RemoteScope::Control),
        remote_token: None,
        remote_store: Some(store.clone()),
    };

    let daemon_endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .alpns(vec![MEW_ALPN.to_vec()])
        .bind()
        .await?;
    let _ = tokio::time::timeout(Duration::from_secs(15), daemon_endpoint.online()).await;
    let daemon_node_id = daemon_endpoint.id().to_string();
    let router = iroh::protocol::Router::builder(daemon_endpoint)
        .accept(MEW_ALPN, handler)
        .spawn();

    let phone_key = iroh::SecretKey::generate();
    let core = MobileCore::new(
        phone_key.to_bytes().to_vec(),
        core_data_dir.to_str().unwrap().into(),
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    let (listener, events) = TestListener::new();
    core.set_listener(Arc::new(listener));

    let daemon_id = core.add_daemon_with_token(daemon_node_id, "Remote daemon".into(), invite);
    core.connect(daemon_id.clone());
    wait_for_event(&events, 30, |e| {
        matches!(
            e,
            CoreEvent::DaemonStatusChanged {
                status: mew_mobile_core::DaemonStatus::Connected,
                ..
            }
        )
    });

    // The invite paired this phone as a full-control device and is now spent.
    let phone_node = core.node_id();
    let state = store.snapshot();
    assert!(state
        .active_devices(mew_daemon::remote::unix_now())
        .any(|device| device.node_id == phone_node && device.scope == RemoteScope::Control));
    assert!(state.pairings.is_empty(), "an invite must be single use");

    // The consumed credential is gone from memory and from disk.
    assert_eq!(core.list_daemons()[0].pairing_token, None);
    let saved = mew_mobile_core::DaemonRegistry::load(core_data_dir.join("daemons.json"))?;
    assert_eq!(saved.get(&daemon_id).unwrap().pairing_token, None);

    // Reconnecting sends no credential and still authorizes.
    core.disconnect(daemon_id.clone());
    events.lock().unwrap().clear();
    core.connect(daemon_id.clone());
    wait_for_event(&events, 30, |e| {
        matches!(
            e,
            CoreEvent::DaemonStatusChanged {
                status: mew_mobile_core::DaemonStatus::Connected,
                ..
            }
        )
    });

    core.disconnect(daemon_id);
    router.shutdown().await?;
    Ok(())
}
