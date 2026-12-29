//! End-to-end tests for daemon-hosted extensions, panels, and swarm workers.

use std::path::PathBuf;
use std::sync::Arc;

use super::build_daemon_server_with_config_and_extensions;
use super::daemon_extensions::{
    build_daemon_host_rpc, shutdown_server_extensions, spawn_extension_event_pump,
    LateBoundDaemonControl,
};

struct ExtensionHarness {
    _session_dir: tempfile::TempDir,
    server: mew_daemon::DaemonServer,
    broker: Arc<mew_ext_broker::ExtensionBroker>,
    late_control: LateBoundDaemonControl,
    client: mew_daemon::DaemonClient,
    notify_rx: tokio::sync::mpsc::Receiver<mew_protocol::ServerMessage>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl ExtensionHarness {
    async fn start(
        plugin_dirs: Vec<PathBuf>,
        exts: Vec<mew_ext_broker::DiscoveredExtension>,
        mode: mew_hooks::PermissionMode,
        expected_tools: usize,
    ) -> Self {
        let late_control: LateBoundDaemonControl = Arc::new(std::sync::RwLock::new(None));
        let host = mew_hooks::PluginHost {
            notify: Arc::new(|_| {}),
            config_read: Arc::new(|_| None),
            log: Arc::new(|_| {}),
            storage_read: Arc::new(|_| None),
            storage_write: Arc::new(|_, _| {}),
            storage_delete: Arc::new(|_| {}),
            set_ui: Arc::new(|_, _| {}),
            rpc: Some(build_daemon_host_rpc(Arc::clone(&late_control))),
        };
        let broker = Arc::new(
            mew_ext_broker::ExtensionBroker::from_dirs_filtered_with_config(
                plugin_dirs,
                host,
                &[],
                std::collections::HashMap::new(),
                std::time::Duration::from_secs(5),
                None,
                &exts,
            )
            .await
            .expect("extension broker spawns"),
        );
        let dynamic_tools: Vec<Arc<dyn mew_tools::Tool>> =
            mew_hooks::Dispatcher::on_register_tools(broker.as_ref())
                .await
                .into_iter()
                .map(|reg| {
                    Arc::new(mew_hooks_runtime::DynamicTool::new(reg)) as Arc<dyn mew_tools::Tool>
                })
                .collect();
        assert_eq!(dynamic_tools.len(), expected_tools);
        let _ = mew_hooks::Dispatcher::on_register_slash_commands(broker.as_ref()).await;

        let session_dir = tempfile::tempdir().expect("temp session dir");
        let server = build_daemon_server_with_config_and_extensions(
            Vec::new(),
            mew_config::Config::default(),
            None,
            true,
            "fake",
            Some("fake".into()),
            false,
            mode,
            broker.clone(),
            exts,
            dynamic_tools,
            Some(session_dir.path().to_path_buf()),
        )
        .unwrap();
        *late_control.write().unwrap() = Some(server.control());
        let (event_cb, pump_shutdown) = spawn_extension_event_pump(broker.clone());
        let control_to_clear = Arc::clone(&late_control);
        server
            .session_manager
            .extension_cleanup
            .lock()
            .unwrap()
            .push(Box::new(move || {
                *control_to_clear.write().unwrap() = None;
                let _ = pump_shutdown.send(());
            }));
        let server = server.with_extension_hooks(broker.clone(), event_cb);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let sm = server.session_manager.clone();
        let gs = server.groups_store.clone();
        let ts = server.thinking_setter.clone();
        let ase = server.auto_summary_enabled.clone();
        let accept_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = mew_daemon::handle_connection(stream, sm, gs, ts, ase).await;
        });

        let (client, notify_rx) = mew_daemon::DaemonClient::connect(&format!("ws://{addr}"))
            .await
            .unwrap();
        Self {
            _session_dir: session_dir,
            server,
            broker,
            late_control,
            client,
            notify_rx,
            accept_task,
        }
    }

    async fn new_session(&mut self) -> String {
        self.client.new_session().await.unwrap();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), self.notify_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                mew_protocol::ServerMessage::SessionReady { session_id, .. } => return session_id,
                _ => continue,
            }
        }
    }

    async fn shutdown(self) {
        shutdown_server_extensions(&self.server.session_manager).await;
        assert!(
            self.late_control.read().unwrap().is_none(),
            "late_control must be cleared on shutdown to break Arc cycle"
        );
        self.accept_task.abort();
    }
}

#[tokio::test]
async fn extension_broker_runs_slash_commands_and_session_rpcs_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let ext_dir = dir.path().join("ext");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let script_path = ext_dir.join("swarm_test.py");
    let script = r#"#!/usr/bin/env python3
import json, sys, threading

write_lock = threading.Lock()
cv = threading.Condition()
responses = {}
events = []
next_rpc_id = 100

def send(obj):
    with write_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def log(msg):
    sys.stderr.write(msg + "\n")
    sys.stderr.flush()

def rpc(method, params):
    global next_rpc_id
    with cv:
        rid = next_rpc_id
        next_rpc_id += 1
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
    with cv:
        cv.wait_for(lambda: rid in responses, timeout=2.0)
        return responses.pop(rid)

def handle_call_tool(req_id, params):
    try:
        ctx = params.get("context", {})
        parent = ctx.get("session_id")
        grp_resp = rpc("groups/create", {"name": "swarm-grp"})
        grp = grp_resp["group_id"]
        sess_resp = rpc("sessions/create", {
            "group_id": grp,
            "title": "worker-1",
            "parent_session_id": parent,
            "permission_mode": "dangerous",
        })
        sess = sess_resp["session_id"]
        turn = rpc("sessions/prompt", {"session_id": sess, "text": "hello worker"})["turn_id"]
        with cv:
            cv.wait_for(
                lambda: any(e.get("type") == "turn.ended" and e.get("session_id") == sess for e in events),
                timeout=2.0,
            )
            ended = [e for e in events if e.get("type") == "turn.ended" and e.get("session_id") == sess]
            seen_events = list(events)
        result = {
            "parent_session_id": parent,
            "group_id": grp,
            "worker_session_id": sess,
            "turn_id": turn,
            "turn_ended": ended[0] if ended else None,
            "seen_events": seen_events,
        }
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(result)})
    except Exception as exc:
        log(f"error: {exc}")
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps({"error": str(exc)})})

for line in sys.stdin:
    msg = json.loads(line)
    if "method" not in msg and "id" in msg:
        with cv:
            responses[msg["id"]] = msg.get("result")
            cv.notify_all()
        continue
    m = msg.get("method")
    if m == "on-register-tools":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": [{"name": "swarm_test_spawn", "description": "spawn worker", "input_schema": {"type": "object"}}]})
    elif m == "on-register-slash-commands":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": [{"name": "test-cmd", "description": "test cmd", "handler_id": "t"}]})
    elif m == "execute-slash-command":
        p = msg["params"]
        send({"jsonrpc": "2.0", "id": msg["id"], "result": json.dumps(f"ran {p['command']} {p['args']} in {p['session_id']}")})
    elif m == "call-tool":
        threading.Thread(target=handle_call_tool, args=(msg["id"], msg["params"]), daemon=True).start()
    elif m == "on-event":
        with cv:
            events.append(msg["params"])
            cv.notify_all()
    elif m == "shutdown":
        break
    elif msg.get("id") is not None:
        p = msg.get("params") or {}
        if m == "on-system-prompt":
            res = p.get("system", "")
        elif m == "on-user-input":
            res = p.get("input", "")
        elif m == "on-chat-message":
            res = p.get("message", {})
        elif m == "on-chat-params":
            res = p.get("params", {})
        elif m == "on-chat-headers":
            res = p.get("headers", {})
        elif m == "on-shell-env":
            res = p.get("env", {})
        elif m == "on-tool-execute-before":
            res = {"outcome": "proceed", "input": p.get("input", {})}
        elif m == "on-tool-execute-after":
            res = p.get("output", {})
        elif m == "on-permission-ask":
            res = {"outcome": "proceed", "decision": p.get("decision", "prompt")}
        else:
            res = "ok"
        send({"jsonrpc": "2.0", "id": msg["id"], "result": res})
"#;
    std::fs::write(&script_path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Spawn as a bare plugin (`SpawnSpec::Path`) to exercise the legacy bare-plugin
    // path alongside `build_daemon_host_rpc` (manifest extensions are covered under
    // real Seatbelt in the kitchen-sink and swarm tests below).
    let mut h = ExtensionHarness::start(
        vec![ext_dir],
        Vec::new(),
        mew_hooks::PermissionMode::Permissive,
        1,
    )
    .await;
    let session_a = h.new_session().await;

    // Leading slash is normalized on registration so executing before ListPluginCommands works.
    let cmd_out = h
        .client
        .execute_plugin_command(&session_a, "/test-cmd", "arg1")
        .await
        .unwrap();
    assert_eq!(cmd_out, format!("ran /test-cmd arg1 in {session_a}"));

    h.client.list_plugin_commands().await.unwrap();
    let cmds = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginCommands { commands } => break commands,
            _ => continue,
        }
    };
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].name, "/test-cmd");

    let regs = mew_hooks::Dispatcher::on_register_tools(h.broker.as_ref()).await;
    let session_a_obj = h.server.session_manager.attach(&session_a).await.unwrap();
    let meta = mew_hooks::ToolCallMeta {
        session_id: session_a.clone(),
        cwd: dir.path().to_string_lossy().into_owned(),
        call_id: "call_1".into(),
    };
    let raw_out = (regs[0].execute)(serde_json::json!({}), meta).await;
    let parsed: serde_json::Value = serde_json::from_str(&raw_out)
        .unwrap_or_else(|e| panic!("invalid JSON from tool: {e}; raw={raw_out}"));
    assert!(
        parsed.get("error").is_none(),
        "tool returned error: {parsed}"
    );
    assert_eq!(parsed["parent_session_id"], session_a);
    let worker_id = parsed["worker_session_id"].as_str().unwrap();
    assert_eq!(parsed["turn_ended"]["type"], "turn.ended");
    assert_eq!(parsed["turn_ended"]["payload"]["outcome"], "completed");

    // Extension passed `"permission_mode": "dangerous"` — host RPC must ignore it
    // and inherit the parent session's Permissive mode instead.
    let worker_session = h.server.session_manager.attach(worker_id).await.unwrap();
    let worker_mode = worker_session.agent.lock().await.permission_mode();
    assert_eq!(
        worker_mode,
        mew_hooks::PermissionMode::Permissive,
        "worker session should inherit parent permission mode, never dangerous"
    );
    assert_ne!(session_a_obj.id, worker_id);

    // Direct GuideSubagent / ReadSubagentMessageReceipt against a persistent sess_<ULID>
    // child session must return a rejected receipt cleanly without panicking.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::GuideSubagent {
                session_id: session_a.clone(),
                child_session_id: worker_id.to_string(),
                request_id: "guide_persistent_1".into(),
                text: "steer".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::SubagentMessageReceipt {
                request_id, status, ..
            } if request_id == "guide_persistent_1" => {
                assert_ne!(status, mew_protocol::PromptStatus::Accepted);
                break;
            }
            _ => continue,
        }
    }

    h.shutdown().await;
}

#[tokio::test]
async fn kitchen_sink_extension_exercises_full_phase1_and_phase2_surface() {
    let ext_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/extensions/kitchen-sink")
        .canonicalize()
        .expect("kitchen-sink example directory exists");
    let manifest = mew_ext_broker::parse_manifest(&ext_root.join("mew-ext.toml"))
        .expect("kitchen-sink manifest parses and validates");
    let ext = mew_ext_broker::DiscoveredExtension {
        name: manifest.extension.name.clone(),
        root: ext_root,
        manifest,
        scope: mew_ext_broker::ExtensionScope::Project,
    };

    let mut h = ExtensionHarness::start(
        Vec::new(),
        vec![ext],
        mew_hooks::PermissionMode::Standard,
        2,
    )
    .await;
    let session_id = h.new_session().await;

    h.client.list_plugin_commands().await.unwrap();
    let cmds = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginCommands { commands } => break commands,
            _ => continue,
        }
    };
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].name, "/ks");

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::ListPluginPanels).unwrap(),
        )
        .await
        .unwrap();
    let panels = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanels { panels } => break panels,
            _ => continue,
        }
    };
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].extension, "kitchen-sink");
    assert_eq!(panels[0].panel_id, "inspector");
    assert_eq!(panels[0].title, "Kitchen Sink");

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::ReadPluginPanel {
                extension: "kitchen-sink".into(),
                panel_id: "inspector".into(),
                request_id: "req_read".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let html = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelContent {
                request_id,
                html,
                error,
                ..
            } if request_id == "req_read" => {
                assert!(error.is_none(), "panel read error: {error:?}");
                break html.unwrap();
            }
            _ => continue,
        }
    };
    assert!(html.contains("window.mew.onInit"));

    let cmd_out = h
        .client
        .execute_plugin_command(&session_id, "/ks", "")
        .await
        .unwrap();
    assert!(
        cmd_out.contains("[Open Kitchen Sink](mew://panel/kitchen-sink/inspector)"),
        "unexpected /ks output: {cmd_out}"
    );
    let saw_open = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelOpen {
                extension,
                panel_id,
                ..
            } if extension == "kitchen-sink" && panel_id == "inspector" => break true,
            _ => continue,
        }
    };
    assert!(saw_open);

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "kitchen-sink".into(),
                panel_id: "inspector".into(),
                session_id: session_id.clone(),
                request_id: "req_note".into(),
                payload: serde_json::json!({ "op": "add_note", "text": "hello board" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let mut saw_note_event = false;
    let mut saw_note_result = false;
    while !saw_note_event || !saw_note_result {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelEvent {
                extension,
                panel_id,
                payload,
                ..
            } if extension == "kitchen-sink"
                && panel_id == "inspector"
                && payload["kind"] == "note_added" =>
            {
                assert_eq!(payload["note"]["text"], "hello board");
                saw_note_event = true;
            }
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_note" => {
                assert!(error.is_none(), "add_note error: {error:?}");
                assert_eq!(result.unwrap()["ok"], true);
                saw_note_result = true;
            }
            _ => {}
        }
    }

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "kitchen-sink".into(),
                panel_id: "inspector".into(),
                session_id,
                request_id: "req_spawn".into(),
                payload: serde_json::json!({ "op": "spawn_worker", "title": "ks-worker", "prompt": "hi" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let mut worker_id: Option<String> = None;
    let mut saw_turn_ended = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while worker_id.is_none() || !saw_turn_ended {
        match tokio::time::timeout_at(deadline, h.notify_rx.recv())
            .await
            .expect("timed out waiting for spawn_worker + turn.ended panel event")
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_spawn" => {
                assert!(error.is_none(), "spawn_worker error: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["ok"], true, "spawn_worker failed: {r}");
                worker_id = r["worker_session_id"].as_str().map(str::to_owned);
            }
            mew_protocol::ServerMessage::PluginPanelEvent {
                extension,
                panel_id,
                payload,
                ..
            } if extension == "kitchen-sink"
                && panel_id == "inspector"
                && payload["kind"] == "lifecycle"
                && payload["event"]["type"] == "turn.ended" =>
            {
                assert_eq!(payload["event"]["payload"]["outcome"], "completed");
                saw_turn_ended = true;
            }
            _ => {}
        }
    }
    assert!(worker_id.is_some());

    h.shutdown().await;
}

#[tokio::test]
async fn swarm_extension_orchestrates_persistent_and_ephemeral_workers_end_to_end() {
    let src_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/extensions/swarm")
        .canonicalize()
        .expect("swarm example directory exists");
    let tmp = tempfile::tempdir().unwrap();
    let ext_root = tmp.path().join("swarm");
    std::fs::create_dir_all(ext_root.join("ui")).unwrap();
    std::fs::copy(src_root.join("mew-ext.toml"), ext_root.join("mew-ext.toml")).unwrap();
    std::fs::copy(src_root.join("server.py"), ext_root.join("server.py")).unwrap();
    std::fs::copy(
        src_root.join("ui/index.html"),
        ext_root.join("ui/index.html"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            ext_root.join("server.py"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    let manifest = mew_ext_broker::parse_manifest(&ext_root.join("mew-ext.toml"))
        .expect("swarm manifest parses and validates");
    let ext_root_check = ext_root.clone();
    let ext = mew_ext_broker::DiscoveredExtension {
        name: manifest.extension.name.clone(),
        root: ext_root,
        manifest,
        scope: mew_ext_broker::ExtensionScope::Project,
    };

    let mut h = ExtensionHarness::start(
        Vec::new(),
        vec![ext],
        mew_hooks::PermissionMode::Standard,
        7,
    )
    .await;
    let session_id = h.new_session().await;

    h.client.list_plugin_commands().await.unwrap();
    let cmds = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginCommands { commands } => break commands,
            _ => continue,
        }
    };
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].name, "/swarm");

    let cmd_out = h
        .client
        .execute_plugin_command(&session_id, "/swarm", "new Auth Refactor")
        .await
        .unwrap();
    assert!(cmd_out.contains("[Open Swarm](mew://panel/swarm/overview)"));

    for (req_id, payload) in [
        (
            "req_coder",
            serde_json::json!({ "op": "add_worker", "name": "coder", "brief": "implement auth", "persistent": true }),
        ),
        (
            "req_verifier",
            serde_json::json!({ "op": "add_worker", "name": "verifier", "brief": "verify auth", "persistent": false }),
        ),
    ] {
        h.client
            .send_raw(
                &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                    extension: "swarm".into(),
                    panel_id: "overview".into(),
                    session_id: session_id.clone(),
                    request_id: req_id.into(),
                    payload,
                })
                .unwrap(),
            )
            .await
            .unwrap();
    }

    let mut coder_sid: Option<String> = None;
    let mut verifier_sid: Option<String> = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        match tokio::time::timeout_at(deadline, h.notify_rx.recv())
            .await
            .expect("timed out waiting for coder=idle and verifier=done")
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelEvent {
                extension,
                panel_id,
                payload,
                ..
            } if extension == "swarm"
                && panel_id == "overview"
                && payload["kind"] == "snapshot" =>
            {
                let workers = payload["state"]["workers"].as_array().unwrap();
                let coder = workers.iter().find(|w| w["name"] == "coder");
                let verifier = workers.iter().find(|w| w["name"] == "verifier");
                if let Some(c) = coder {
                    coder_sid = c["session_id"].as_str().map(str::to_owned);
                }
                if let Some(v) = verifier {
                    verifier_sid = v["session_id"].as_str().map(str::to_owned);
                }
                if coder.is_some_and(|w| w["state"] == "idle")
                    && verifier.is_some_and(|w| w["state"] == "done")
                {
                    break;
                }
            }
            _ => {}
        }
    }

    let coder_sid = coder_sid.unwrap();
    let verifier_sid = verifier_sid.unwrap();
    let top_level = h.server.session_manager.list().await;
    assert!(
        top_level
            .iter()
            .all(|s| s.session_id != coder_sid && s.session_id != verifier_sid),
        "child worker sessions must not clutter top-level session list"
    );
    let all_sessions = h.server.control().list_sessions(None).await;
    assert!(all_sessions.iter().any(|s| s.session_id == coder_sid));
    assert!(all_sessions.iter().any(|s| s.session_id == verifier_sid));
    assert!(h.server.session_manager.attach(&verifier_sid).await.is_ok());

    // Verify O(1) get_session hits active child session.
    let (info, _state) = h.server.control().get_session(&coder_sid).await.unwrap();
    assert_eq!(info.session_id, coder_sid);

    // Verify models/list RPC works for the Swarm model picker.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "swarm".into(),
                panel_id: "overview".into(),
                session_id: session_id.clone(),
                request_id: "req_models".into(),
                payload: serde_json::json!({ "op": "list_models" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_models" => {
                assert!(error.is_none(), "list_models error: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["ok"], true, "list_models failed: {r}");
                assert!(r["models"].is_array());
                break;
            }
            _ => continue,
        }
    }

    // Verify SubscribeChildSession + PromptChildSession deliver live ChildSessionStream events.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::SubscribeChildSession {
                session_id: session_id.clone(),
                child_session_id: coder_sid.clone(),
                subscribe: true,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PromptChildSession {
                session_id: session_id.clone(),
                child_session_id: coder_sid.clone(),
                request_id: "req_direct_coder".into(),
                text: "direct ping".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let mut saw_receipt = false;
    let mut saw_stream = false;
    let stream_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !saw_receipt || !saw_stream {
        match tokio::time::timeout_at(stream_deadline, h.notify_rx.recv())
            .await
            .expect("timed out waiting for PromptChildSession receipt + ChildSessionStream")
            .unwrap()
        {
            mew_protocol::ServerMessage::SubagentMessageReceipt {
                request_id,
                status,
                message,
                ..
            } if request_id == "req_direct_coder" => {
                assert_eq!(
                    status,
                    mew_protocol::PromptStatus::Accepted,
                    "msg: {message:?}"
                );
                saw_receipt = true;
            }
            mew_protocol::ServerMessage::ChildSessionStream {
                session_id: ev_parent,
                child_session_id: ev_child,
                event,
            } if ev_parent == session_id && ev_child == coder_sid => {
                if matches!(event, mew_message::ProviderEventWire::MessageEnd { .. }) {
                    saw_stream = true;
                }
            }
            _ => continue,
        }
    }
    // Wait for swarm's lifecycle event pump to settle @coder back to idle before
    // verifying that a board mention wakes it again (rather than queueing).
    let settle_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(settle_deadline, h.notify_rx.recv())
            .await
            .expect("timed out waiting for @coder to settle to idle after direct ping")
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelEvent {
                extension,
                panel_id,
                payload,
                ..
            } if extension == "swarm"
                && panel_id == "overview"
                && payload["kind"] == "snapshot" =>
            {
                if payload["state"]["workers"]
                    .as_array()
                    .and_then(|arr| arr.iter().find(|w| w["name"] == "coder"))
                    .is_some_and(|w| w["state"] == "idle")
                {
                    break;
                }
            }
            _ => continue,
        }
    }

    h.client
        .read_subagent_history(&session_id, &coder_sid, "hist_coder")
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::SubagentHistory {
                request_id,
                messages,
                error,
                ..
            } if request_id == "hist_coder" => {
                assert!(error.is_none(), "read_subagent_history failed: {error:?}");
                assert!(
                    !messages.is_empty(),
                    "expected coder child history to contain turn messages"
                );
                break;
            }
            _ => continue,
        }
    }

    assert!(
        !ext_root_check.join(".swarm-state").exists(),
        "swarm must not write state into PACKAGE_DIR"
    );

    let session_b = h
        .server
        .control()
        .create_session(mew_daemon::CreateSessionOpts::default())
        .await
        .unwrap();
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "swarm".into(),
                panel_id: "overview".into(),
                session_id: session_b,
                request_id: "req_isolated".into(),
                payload: serde_json::json!({ "op": "get_state" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_isolated" => {
                assert!(error.is_none(), "isolated get_state failed: {error:?}");
                let r = result.unwrap();
                assert!(r["swarm"].is_null(), "session_b should have no swarm: {r}");
                assert_eq!(r["workers"].as_array().unwrap().len(), 0);
                assert_eq!(r["board"].as_array().unwrap().len(), 0);
                break;
            }
            _ => continue,
        }
    }

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "swarm".into(),
                panel_id: "overview".into(),
                session_id: session_id.clone(),
                request_id: "req_post".into(),
                payload: serde_json::json!({ "op": "post", "body": "@coder please double-check" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let woken_coder = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_post" => {
                assert!(error.is_none(), "post failed: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["ok"], true, "spawn_worker failed: {r}");
                break r["woken"].as_array().unwrap().iter().any(|v| v == "coder");
            }
            _ => continue,
        }
    };
    assert!(woken_coder, "mentioning @coder should wake coder");

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "swarm".into(),
                panel_id: "overview".into(),
                session_id: session_id.clone(),
                request_id: "req_kill".into(),
                payload: serde_json::json!({ "op": "kill_worker", "name": "verifier" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let killed_ok = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_kill" => {
                assert!(error.is_none(), "kill failed: {error:?}");
                break result.unwrap()["ok"].as_bool().unwrap_or(false);
            }
            _ => continue,
        }
    };
    assert!(killed_ok);
    assert!(
        h.server
            .control()
            .list_sessions(None)
            .await
            .iter()
            .all(|s| s.session_id != verifier_sid),
        "killed worker session should be deleted from active and idle lists"
    );
    assert!(
        !h._session_dir.path().join(&verifier_sid).exists(),
        "killed worker directory should be removed from disk"
    );
    let parent_meta = mew_session::Meta::read(h._session_dir.path(), &session_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !parent_meta.children_session_ids.contains(&verifier_sid),
        "killed worker should be pruned from parent children_session_ids"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn tasks_extension_persists_project_scoped_tasks_across_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let src_root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/tasks");
    let ext_root = tmp.path().join("tasks");
    std::fs::create_dir_all(ext_root.join("ui")).unwrap();
    for rel in ["mew-ext.toml", "server.py", "ui/index.html", "ui/icon.svg"] {
        std::fs::copy(src_root.join(rel), ext_root.join(rel)).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            ext_root.join("server.py"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    let manifest = mew_ext_broker::parse_manifest(&ext_root.join("mew-ext.toml"))
        .expect("tasks manifest parses and validates");
    let ext = mew_ext_broker::DiscoveredExtension {
        name: manifest.extension.name.clone(),
        root: ext_root,
        manifest,
        scope: mew_ext_broker::ExtensionScope::Project,
    };

    let mut h = ExtensionHarness::start(
        Vec::new(),
        vec![ext],
        mew_hooks::PermissionMode::Standard,
        4,
    )
    .await;
    let session_a = h
        .server
        .control()
        .create_session(mew_daemon::CreateSessionOpts {
            cwd: Some(project_dir.path().to_path_buf()),
            ..Default::default()
        })
        .await
        .unwrap();
    let session_b = h
        .server
        .control()
        .create_session(mew_daemon::CreateSessionOpts {
            cwd: Some(project_dir.path().to_path_buf()),
            ..Default::default()
        })
        .await
        .unwrap();

    // Panel metadata includes sanitized SVG icon and emerald color.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::ListPluginPanels).unwrap(),
        )
        .await
        .unwrap();
    let panels = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanels { panels } => break panels,
            _ => continue,
        }
    };
    let board = panels
        .iter()
        .find(|p| p.extension == "tasks" && p.panel_id == "board")
        .expect("tasks/board panel listed");
    assert_eq!(board.color.as_deref(), Some("emerald"));
    assert!(
        board
            .icon_svg
            .as_deref()
            .is_some_and(|s| s.starts_with("<svg") && s.ends_with("</svg>")),
        "expected normalized svg icon, got {:?}",
        board.icon_svg
    );

    // Session A adds a project task via panel action.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "tasks".into(),
                panel_id: "board".into(),
                session_id: session_a,
                request_id: "req_add".into(),
                payload: serde_json::json!({
                    "op": "add",
                    "title": "Wire panel icons",
                    "priority": "high"
                }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let task_id = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_add" => {
                assert!(error.is_none(), "add failed: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["ok"], true, "add failed: {r}");
                break r["task"]["id"].as_str().unwrap().to_string();
            }
            _ => continue,
        }
    };

    // Session B (same workspace cwd) sees the same task, marks it done, and clears done.
    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "tasks".into(),
                panel_id: "board".into(),
                session_id: session_b.clone(),
                request_id: "req_get_b".into(),
                payload: serde_json::json!({ "op": "get_state" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let seen = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_get_b" => {
                assert!(error.is_none(), "get_state failed: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["ok"], true);
                break r["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["id"] == task_id && t["title"] == "Wire panel icons");
            }
            _ => continue,
        }
    };
    assert!(seen, "session B should see project task added in session A");

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "tasks".into(),
                panel_id: "board".into(),
                session_id: session_b.clone(),
                request_id: "req_move".into(),
                payload: serde_json::json!({ "op": "move", "id": task_id, "status": "done" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_move" => {
                assert!(error.is_none(), "move failed: {error:?}");
                assert_eq!(result.unwrap()["task"]["status"], "done");
                break;
            }
            _ => continue,
        }
    }

    h.client
        .send_raw(
            &mew_protocol::encode_json(&mew_protocol::ClientMessage::PluginPanelAction {
                extension: "tasks".into(),
                panel_id: "board".into(),
                session_id: session_b,
                request_id: "req_clear".into(),
                payload: serde_json::json!({ "op": "clear_done" }),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), h.notify_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            mew_protocol::ServerMessage::PluginPanelActionResult {
                request_id,
                result,
                error,
                ..
            } if request_id == "req_clear" => {
                assert!(error.is_none(), "clear_done failed: {error:?}");
                let r = result.unwrap();
                assert_eq!(r["removed"], 1);
                assert_eq!(r["tasks"].as_array().unwrap().len(), 0);
                break;
            }
            _ => continue,
        }
    }

    h.shutdown().await;
}
