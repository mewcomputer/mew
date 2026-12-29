//! Extension broker, consent resolver, host-RPC wiring, and ordered lifecycle
//! event pump for `mew daemon`.

use anyhow::Result;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;

use super::build_daemon_server_with_config_and_extensions;

pub(super) type LateBoundDaemonControl = Arc<std::sync::RwLock<Option<mew_daemon::DaemonControl>>>;

const EVENT_QUEUE_CAPACITY: usize = 512;

#[derive(Deserialize)]
struct SessionsListParams {
    #[serde(default)]
    group_id: Option<String>,
}

#[derive(Deserialize)]
struct SessionIdParams {
    session_id: String,
}

/// Intentionally omits `permission_mode` so untrusted extensions cannot bypass
/// the permission engine or request `"dangerous"` mode.
#[derive(Deserialize)]
struct SessionsCreateParams {
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    thinking_variant: Option<String>,
    #[serde(default)]
    parent_session_id: Option<String>,
}

#[derive(Deserialize)]
struct SessionsSetModelParams {
    session_id: String,
    provider: String,
    model: String,
    #[serde(default)]
    thinking_variant: Option<String>,
}

#[derive(Deserialize)]
struct SessionsPromptParams {
    session_id: String,
    text: String,
}

#[derive(Deserialize)]
struct GroupsCreateParams {
    name: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Deserialize)]
struct PanelEventParams {
    panel_id: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    payload: serde_json::Value,
}

#[derive(Deserialize)]
struct OpenPanelParams {
    panel_id: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
struct PanelStatusParams {
    panel_id: String,
    #[serde(default)]
    session_id: Option<String>,
    status: String,
    #[serde(default)]
    badge: Option<String>,
}

fn parse_params<T: serde::de::DeserializeOwned>(
    params: serde_json::Value,
) -> std::result::Result<T, mew_hooks::HostRpcError> {
    serde_json::from_value(params)
        .map_err(|e| mew_hooks::HostRpcError::invalid_params(e.to_string()))
}

pub(super) async fn shutdown_server_extensions(session_manager: &mew_daemon::SessionManager) {
    let cleanups = {
        let mut guard = session_manager.extension_cleanup.lock().unwrap();
        std::mem::take(&mut *guard)
    };
    for cleanup in cleanups {
        cleanup();
    }
    if let Some(dispatcher) = session_manager.extension_dispatcher.get() {
        dispatcher.shutdown().await;
    }
}

pub(super) fn spawn_extension_event_pump(
    broker: Arc<mew_ext_broker::ExtensionBroker>,
) -> (
    mew_daemon::DaemonEventCallback,
    tokio::sync::oneshot::Sender<()>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Option<String>, serde_json::Value)>(
        EVENT_QUEUE_CAPACITY,
    );
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                maybe = rx.recv() => {
                    let Some((event_type, session_id, payload)) = maybe else {
                        break;
                    };
                    broker
                        .emit_event(
                            &event_type,
                            session_id.as_deref(),
                            mew_ext_broker::EventContent::Meta,
                            payload,
                        )
                        .await;
                }
            }
        }
    });
    let cb: mew_daemon::DaemonEventCallback = Arc::new(move |event_type, session_id, payload| {
        if let Err(err) = tx.try_send((event_type, session_id, payload)) {
            tracing::warn!(error = %err, "dropping extension lifecycle event: queue full or closed");
        }
    });
    (cb, shutdown_tx)
}

fn build_daemon_consent_resolver() -> mew_ext_broker::ConsentResolver {
    let state = mew_ext_broker::ConsentState::load();
    Box::new(move |name, manifest| match manifest {
        Some(manifest) => {
            let requested = manifest.requested_capabilities();
            match state.get_granted_caps(name) {
                Some(granted_ids) => {
                    let persisted = mew_ext_broker::reconstruct_caps(&granted_ids);
                    let clamped = persisted.intersect(&requested);
                    mew_ext_broker::ConsentDecision::ApprovedWithCaps(clamped)
                }
                None => {
                    tracing::warn!(
                        extension = name,
                        "extension is not approved for headless daemon mode; running observe-only. Run `mew ext approve {name}` to grant capabilities."
                    );
                    mew_ext_broker::ConsentDecision::Restricted
                }
            }
        }
        None => match state.get_granted_caps(name) {
            Some(ids) if mew_ext_broker::is_legacy_full(&ids) => {
                mew_ext_broker::ConsentDecision::Approved
            }
            Some(_) => mew_ext_broker::ConsentDecision::Restricted,
            None => {
                tracing::warn!(
                    plugin = name,
                    "bare plugin is not approved for headless daemon mode; running observe-only"
                );
                mew_ext_broker::ConsentDecision::Restricted
            }
        },
    })
}

pub(super) fn build_daemon_host_rpc(control: LateBoundDaemonControl) -> mew_hooks::AsyncHostRpcFn {
    Arc::new(
        move |plugin_name: String, method: String, params: serde_json::Value| {
            let control = Arc::clone(&control);
            Box::pin(async move {
                let ctrl =
                    control.read().unwrap().clone().ok_or_else(|| {
                        mew_hooks::HostRpcError::internal("daemon control not ready")
                    })?;
                match method.as_str() {
                    "sessions/list" => {
                        let p: SessionsListParams = parse_params(params)?;
                        let sessions = ctrl.list_sessions(p.group_id.as_deref()).await;
                        Ok(serde_json::json!({ "sessions": sessions }))
                    }
                    "sessions/get" => {
                        let p: SessionIdParams = parse_params(params)?;
                        let (session, state) =
                            ctrl.get_session(&p.session_id).await.ok_or_else(|| {
                                mew_hooks::HostRpcError::not_found(format!(
                                    "session '{}' not found",
                                    p.session_id
                                ))
                            })?;
                        Ok(serde_json::json!({ "session": session, "state": state }))
                    }
                    "sessions/create" => {
                        let p: SessionsCreateParams = parse_params(params)?;
                        let opts = mew_daemon::CreateSessionOpts {
                            cwd: p.cwd,
                            group_id: p.group_id,
                            title: p.title,
                            provider: p.provider,
                            model: p.model,
                            persona: p.persona,
                            thinking_variant: p.thinking_variant,
                            permission_mode: None,
                            parent_session_id: p.parent_session_id,
                        };
                        let session_id = ctrl
                            .create_session(opts)
                            .await
                            .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "session_id": session_id }))
                    }
                    "sessions/set-model" => {
                        let p: SessionsSetModelParams = parse_params(params)?;
                        ctrl.set_model(
                            &p.session_id,
                            &p.provider,
                            &p.model,
                            p.thinking_variant.as_deref(),
                        )
                        .await
                        .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "sessions/delete" => {
                        let p: SessionIdParams = parse_params(params)?;
                        ctrl.delete_session(&p.session_id)
                            .await
                            .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "sessions/prompt" => {
                        let p: SessionsPromptParams = parse_params(params)?;
                        let turn_id = ctrl
                            .prompt_session(&p.session_id, p.text)
                            .await
                            .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "turn_id": turn_id }))
                    }
                    "sessions/cancel" => {
                        let p: SessionIdParams = parse_params(params)?;
                        ctrl.cancel_session(&p.session_id)
                            .await
                            .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "groups/create" => {
                        let p: GroupsCreateParams = parse_params(params)?;
                        let group_id = ctrl
                            .create_group(p.name, p.color)
                            .await
                            .map_err(|e| mew_hooks::HostRpcError::internal(format!("{e:#}")))?;
                        Ok(serde_json::json!({ "group_id": group_id }))
                    }
                    "ui/panel-event" => {
                        let p: PanelEventParams = parse_params(params)?;
                        ctrl.broadcast_panel_event(
                            plugin_name,
                            p.panel_id,
                            p.session_id,
                            p.payload,
                        )
                        .await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "ui/open-panel" => {
                        let p: OpenPanelParams = parse_params(params)?;
                        ctrl.broadcast_panel_open(plugin_name, p.panel_id, p.session_id, p.title)
                            .await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "ui/panel-status" => {
                        let p: PanelStatusParams = parse_params(params)?;
                        ctrl.broadcast_panel_status(
                            plugin_name,
                            p.panel_id,
                            p.session_id,
                            p.status,
                            p.badge,
                        )
                        .await;
                        Ok(serde_json::json!({ "ok": true }))
                    }
                    "models/list" => {
                        let models = ctrl.list_models().await;
                        Ok(serde_json::json!({ "models": models }))
                    }
                    other => Err(mew_hooks::HostRpcError::method_not_found(other)),
                }
            })
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn build_daemon_server_with_extensions(
    mcp_tools: Vec<Arc<dyn mew_tools::Tool>>,
    cfg: mew_config::Config,
    cat: Option<mew_catalog::Catalog>,
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
) -> Result<mew_daemon::DaemonServer> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let discovered_extensions = mew_ext_broker::discover_extensions(&cwd);
    let state = mew_config::load_state().unwrap_or_default();
    let late_control: LateBoundDaemonControl = Arc::new(std::sync::RwLock::new(None));
    let host = mew_hooks::PluginHost {
        notify: Arc::new(|msg| tracing::info!(plugin_notify = %msg, "extension notification")),
        config_read: Arc::new(|_key| None),
        log: Arc::new(|msg| tracing::info!(plugin_log = %msg, "extension log")),
        storage_read: Arc::new(|_key| None),
        storage_write: Arc::new(|_key, _val| {}),
        storage_delete: Arc::new(|_key| {}),
        set_ui: Arc::new(|_key, _val| {}),
        rpc: Some(build_daemon_host_rpc(Arc::clone(&late_control))),
    };
    let plugin_dirs = mew_hooks_runtime::PluginLoader::default_dirs();
    let broker = Arc::new(
        mew_ext_broker::ExtensionBroker::from_dirs_filtered_with_config(
            plugin_dirs,
            host,
            &state.disabled_plugins,
            cfg.plugins.clone(),
            mew_ext_broker::ExtensionBroker::default_timeout(),
            Some(build_daemon_consent_resolver()),
            &discovered_extensions,
        )
        .await?,
    );
    let dynamic_tools: Vec<Arc<dyn mew_tools::Tool>> =
        mew_hooks::Dispatcher::on_register_tools(broker.as_ref())
            .await
            .into_iter()
            .map(|reg| {
                Arc::new(mew_hooks_runtime::DynamicTool::new(reg)) as Arc<dyn mew_tools::Tool>
            })
            .collect();
    // Populate slash-command registry eagerly so ExecutePluginCommand works
    // before any client sends ListPluginCommands.
    let _ = mew_hooks::Dispatcher::on_register_slash_commands(broker.as_ref()).await;
    let dispatcher: Arc<dyn mew_hooks::Dispatcher> = broker.clone();
    let server = match build_daemon_server_with_config_and_extensions(
        mcp_tools,
        cfg,
        cat,
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
        dispatcher.clone(),
        discovered_extensions,
        dynamic_tools,
        None,
    ) {
        Ok(server) => server,
        Err(err) => {
            mew_hooks::Dispatcher::shutdown(broker.as_ref()).await;
            return Err(err);
        }
    };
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
    Ok(server.with_extension_hooks(dispatcher, event_cb))
}
