//! Daemon-related command functions.
//!
//! Extracted from `main.rs` as pure code motion. These build and run the
//! daemon server, handle daemonization / process control, and the iroh
//! pairing flow.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::info;

use mew_agent::Agent;
use mew_message::SessionId;

#[path = "daemon_extensions.rs"]
mod daemon_extensions;
use daemon_extensions::{build_daemon_server_with_extensions, shutdown_server_extensions};
#[cfg(feature = "iroh")]
fn remote_invite_payload(node_id: &str, token: &str) -> String {
    format!("computer.mew.mew://{node_id}?token={token}")
}

/// Build a fully-configured `DaemonServer` with the given provider settings.
///
/// This is the shared server-building logic used by both `run_daemon` (Unix/TCP)
/// and `run_daemon_iroh` (iroh p2p). It handles:
/// - Loading config + catalog
/// - Building the agent-builder closure (fake or real provider)
/// - Wiring model switcher, lister, and thinking setter
///
/// The caller is responsible for starting a listener (`run`, `run_tcp`, or `run_iroh`)
/// on the returned server.
pub(crate) async fn build_daemon_server(
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
    shutdown: tokio::sync::watch::Receiver<Option<libc::c_int>>,
) -> Result<Option<mew_daemon::DaemonServer>> {
    let cfg = mew_config::load().context("load config")?;
    let cwd = if fake_provider {
        None
    } else {
        Some(std::env::current_dir().context("determine MCP workspace")?)
    };
    let mut catalog_shutdown = shutdown.clone();
    let catalog = async {
        if fake_provider {
            None
        } else {
            tokio::select! {
                catalog = crate::setup::providers::load_catalog(&cfg) => catalog,
                _ = catalog_shutdown.wait_for(Option::is_some) => None,
            }
        }
    };
    let mut mcp_shutdown = shutdown.clone();
    let mcp_discovery = async {
        match cwd {
            Some(cwd) => crate::setup::agent::discover_mcp_tools(&cwd, async move {
                let _ = mcp_shutdown.wait_for(Option::is_some).await;
            })
            .await
            .context("load MCP servers"),
            None => Ok(Vec::new()),
        }
    };
    let (cat, mcp_tools) = tokio::join!(catalog, mcp_discovery);
    let mcp_tools = mcp_tools?;
    let interrupted = *shutdown.borrow();
    if interrupted.is_some() {
        crate::setup::agent::shutdown_mcp_tools(&mcp_tools).await;
        return Ok(None);
    }

    let result = build_daemon_server_with_extensions(
        mcp_tools.clone(),
        cfg,
        cat,
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
    )
    .await;
    if result.is_err() {
        crate::setup::agent::shutdown_mcp_tools(&mcp_tools).await;
    }
    result.map(Some)
}

pub(crate) fn monitor_shutdown() -> Result<(
    tokio::sync::watch::Receiver<Option<libc::c_int>>,
    tokio::task::JoinHandle<()>,
)> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let (sender, receiver) = tokio::sync::watch::channel(None);
    let task = tokio::spawn(async move {
        let signal = tokio::select! {
            _ = terminate.recv() => libc::SIGTERM,
            _ = interrupt.recv() => libc::SIGINT,
        };
        sender.send_replace(Some(signal));
    });
    Ok((receiver, task))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build_daemon_server_with_config(
    mcp_tools: Vec<Arc<dyn mew_tools::Tool>>,
    cfg: mew_config::Config,
    cat: Option<mew_catalog::Catalog>,
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
) -> Result<mew_daemon::DaemonServer> {
    build_daemon_server_with_config_and_extensions(
        mcp_tools,
        cfg,
        cat,
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
        Arc::new(mew_hooks::NopDispatcher),
        Vec::new(),
        Vec::new(),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_daemon_server_with_config_and_extensions(
    mcp_tools: Vec<Arc<dyn mew_tools::Tool>>,
    cfg: mew_config::Config,
    cat: Option<mew_catalog::Catalog>,
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
    extension_dispatcher: Arc<dyn mew_hooks::Dispatcher>,
    discovered_extensions: Vec<mew_ext_broker::DiscoveredExtension>,
    dynamic_tools: Vec<Arc<dyn mew_tools::Tool>>,
    session_dir: Option<std::path::PathBuf>,
) -> Result<mew_daemon::DaemonServer> {
    let mcp_tools = Arc::new(mcp_tools);
    let shutdown_tools = mcp_tools.clone();
    let discovered_extensions = Arc::new(discovered_extensions);
    let dynamic_tools = Arc::new(dynamic_tools);
    let cfg = Arc::new(cfg);
    let server_router = mew_daemon::router_info_from_config(&cfg);
    // Keep the startup [web_search] settings outside the builder closure,
    // which moves `cfg`, so they can seed the manager's live watch below.
    let server_web_search = cfg.web_search.clone();
    let cat = Arc::new(cat);

    // Clone Arcs for the model switcher/lister before the builder closure
    // moves them. These are only used when !fake_provider.
    let cfg_for_models = Arc::clone(&cfg);
    let cat_for_models = Arc::clone(&cat);

    let (default_provider, default_model) = if fake_provider {
        ("fake".to_string(), "fake".to_string())
    } else {
        let model = model_flag
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| {
                if cfg.default_model.is_empty() {
                    "deepseek-v4-flash".into()
                } else {
                    cfg.default_model.clone()
                }
            });
        crate::setup::providers::resolve_model(
            &cfg,
            cat.as_ref().as_ref(),
            provider_flag,
            Some(model),
        )
    };
    info!(model = %default_model, "mew daemon starting");
    #[cfg(unix)]
    let agy_models = {
        let cache = Arc::new(crate::setup::antigravity::ModelCache::new(
            cfg.antigravity.isolated,
        ));
        if !fake_provider && cfg.providers.contains_key("antigravity") {
            let _ = cache.refresh();
        }
        cache
    };
    #[cfg(unix)]
    let agy_models_builder = Arc::clone(&agy_models);
    let builder: mew_daemon::AgentBuilder = Arc::new(move |params| {
        let cwd = params
            .cwd
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let mut session_cfg = (*cfg).clone();
        let mut provider_id = default_provider.clone();
        let mut model_id = default_model.clone();
        let mut permission_mode = mode;
        if let Some(policy) = &params.policy {
            if let Some(provider) = &policy.provider {
                provider_id.clone_from(provider);
            }
            if let Some(model) = &policy.model {
                model_id.clone_from(model);
            }
            session_cfg.default_persona = policy.persona.clone().unwrap_or_else(|| "none".into());
            permission_mode = mew_hooks::PermissionMode::from_id(&policy.permission_mode)
                .with_context(|| {
                    format!("invalid saved permission mode '{}'", policy.permission_mode)
                })?;
        }
        let personas = if fake_provider {
            mew_personas::builtin_defaults()
        } else {
            mew_personas::Loader::new(cwd.clone())
                .load()
                .context("load session personas")?
        };
        let persona = if matches!(session_cfg.default_persona.as_str(), "none" | "default") {
            None
        } else {
            Some(
                personas
                    .iter()
                    .find(|persona| persona.name == session_cfg.default_persona)
                    .with_context(|| {
                        format!(
                            "session persona '{}' is unavailable",
                            session_cfg.default_persona
                        )
                    })?,
            )
        };
        if params.policy.is_none() {
            if let Some(pin) = persona.and_then(|persona| persona.config.model.as_deref()) {
                (provider_id, model_id) =
                    crate::setup::providers::split_provider_model(pin, &provider_id);
            }
        }
        if provider_id.trim().is_empty() || model_id.trim().is_empty() {
            anyhow::bail!("session provider and model must not be empty")
        }
        let session_id: Option<SessionId> = params
            .session_id
            .strip_prefix("sess_")
            .and_then(|id| ulid::Ulid::from_string(id).ok());
        let todos_path = params
            .writer
            .path()
            .parent()
            .map(|path| path.join("todos.json"));
        let mut agent = if fake_provider {
            if provider_id != "fake" || model_id != "fake" {
                anyhow::bail!("fake daemon only supports fake/fake")
            }
            let provider = Arc::new(mew_provider_fake::FakeProvider::new(
                mew_provider_fake::FakeProvider::text_response("hello from fake provider"),
            ));
            let mut fake_tools = mcp_tools.as_ref().clone();
            fake_tools.extend(dynamic_tools.as_ref().iter().cloned());
            let mut agent = Agent::new(
                provider,
                extension_dispatcher.clone(),
                Some(params.writer),
                fake_tools,
                session_id,
            );
            let mut extra_roots = Vec::new();
            if params.scratch {
                extra_roots.push(cwd.clone());
            }
            if let Some(dir) = todos_path.as_ref().and_then(|p| p.parent()) {
                let uploads_dir = dir.join("uploads");
                if !extra_roots.contains(&uploads_dir) {
                    extra_roots.push(uploads_dir);
                }
            }
            agent.cwd = cwd.clone();
            agent.workspace_roots = crate::setup::agent::resolve_workspace_roots(
                &session_cfg.workspace.roots,
                &cwd,
                &extra_roots,
            );
            agent.set_model_info(&model_id, &provider_id);
            agent.todos_path = todos_path;
            agent.set_permission_engine(
                crate::setup::agent::build_permission_engine_with_extra_roots(
                    &session_cfg,
                    permission_mode,
                    &cwd,
                    &extra_roots,
                ),
            );
            agent.set_personas(personas.clone());
            if let Some(persona) = persona {
                agent.apply_persona(persona);
            }
            agent
        } else {
            let provider = build_session_provider(
                &session_cfg,
                cat.as_ref().as_ref(),
                &provider_id,
                &model_id,
                raw,
                session_id,
                #[cfg(unix)]
                Some(&agy_models_builder),
            )?;
            let mut session_tools = mcp_tools.as_ref().clone();
            session_tools.extend(dynamic_tools.as_ref().iter().cloned());
            crate::setup::agent::build_session_agent(
                &session_cfg,
                cat.as_ref().as_ref(),
                provider,
                &provider_id,
                &model_id,
                raw,
                permission_mode,
                Some(params.writer),
                session_id,
                Some(cwd),
                extension_dispatcher.clone(),
                todos_path,
                discovered_extensions.as_slice(),
                session_tools.as_slice(),
                &params.web_search,
                &params.router,
                params.scratch,
            )?
        };
        let always_on = cat.as_ref().as_ref().is_some_and(|c| {
            crate::setup::providers::provider_thinking_always_on(c, &provider_id, &model_id)
        });
        let variant = params.policy.as_ref().and_then(|policy| {
            match policy.thinking_variant.as_deref() {
                Some(v) => Some(v),
                // Saved policy with no variant (off) falls back to the model's
                // default effort level when thinking cannot be disabled.
                None if always_on => None,
                None => Some(""),
            }
        });
        apply_session_thinking(
            &mut agent,
            cat.as_ref().as_ref(),
            &model_id,
            variant,
            #[cfg(unix)]
            Some(&agy_models_builder),
        )?;
        Ok((agent, Some(model_id), Some(provider_id)))
    });

    // Two listeners can run concurrently via `tokio::try_join!`. The builder
    // closure is wrapped in an Arc (so the daemon API takes Arc<dyn Fn>),
    // letting both servers share the same one.
    let mut server = match session_dir {
        Some(dir) => mew_daemon::DaemonServer::with_session_dir(builder, dir),
        None => mew_daemon::DaemonServer::new(builder),
    };
    server.shutdown_tools = shutdown_tools;
    // The builder holds a Config snapshot; the live [web_search] settings
    // come from the manager's watch, so seed it from config.toml here.
    server
        .session_manager
        .set_web_search_config(server_web_search);
    server.session_manager.set_router_config(server_router);

    // Enable model switching for non-fake providers.
    if fake_provider {
        let switcher: mew_daemon::ModelSwitcher =
            Arc::new(|agent: &mut Agent, provider: &str, model: &str| {
                if provider != "fake" || model != "fake" {
                    anyhow::bail!("fake daemon only supports fake/fake")
                }
                agent.set_model_info(model, provider);
                Ok((provider.to_owned(), model.to_owned()))
            });
        let lister: mew_daemon::ModelLister = Arc::new(|| {
            (
                vec![mew_protocol::ModelInfo {
                    id: "fake/fake".into(),
                    provider: "fake".into(),
                    model: "fake".into(),
                    display_name: None,
                    description: Some("local test model · standard".into()),
                    thinking_variants: Vec::new(),
                    thinking_budget: None,
                    thinking_always_on: false,
                    context_window: None,
                }],
                None,
            )
        });
        server = server.with_model_management(switcher, lister);
    } else {
        let raw2 = raw;

        // Clone Arcs for each closure before either captures them.
        let cfg_lister = Arc::clone(&cfg_for_models);
        let cat_lister = Arc::clone(&cat_for_models);
        let cfg_switcher = Arc::clone(&cfg_for_models);
        let cat_switcher = Arc::clone(&cat_for_models);
        #[cfg(unix)]
        let agy_models_switcher = Arc::clone(&agy_models);
        #[cfg(unix)]
        let agy_models_thinking = Arc::clone(&agy_models);

        // Model lister: returns all catalog models that belong to
        // configured providers with credentials.
        let lister: mew_daemon::ModelLister = Arc::new(move || {
            let cfg = &*cfg_lister;
            let mut models = Vec::new();

            // Collect provider IDs that are usable. Only show models the user
            // can actually call — an API-key credential OR an OAuth token file
            // (for codex, whose credential is the token file).
            let cred_pids: Vec<String> = cfg
                .providers
                .keys()
                .filter(|pid| crate::setup::providers::provider_available(cfg, pid))
                .cloned()
                .collect();

            if let Some(cat) = cat_lister.as_ref() {
                for provider_id in &cred_pids {
                    for (catalog_provider_id, provider_models) in &cat.providers {
                        if !crate::setup::providers::catalog_provider_matches(
                            provider_id,
                            catalog_provider_id,
                        ) {
                            continue;
                        }
                        for m in provider_models.values() {
                            // Skip image/video/audio generation models — the
                            // agent can't consume their output.
                            if !m.text_output {
                                continue;
                            }
                            let thinking_variants =
                                crate::setup::providers::provider_thinking_variants(
                                    cat,
                                    provider_id,
                                    &m.id,
                                )
                                .into_iter()
                                .filter(|v| v.name != "none" && v.name != "off")
                                .map(|v| mew_protocol::ThinkingVariantInfo { name: v.name })
                                .collect();
                            let thinking_always_on =
                                crate::setup::providers::provider_thinking_always_on(
                                    cat,
                                    provider_id,
                                    &m.id,
                                );
                            models.push(mew_protocol::ModelInfo {
                                id: format!("{}/{}", provider_id, m.id),
                                provider: provider_id.clone(),
                                model: m.id.clone(),
                                display_name: m.display_name.clone(),
                                description: Some(format!(
                                    "{} ctx · {}",
                                    m.context_window,
                                    if m.reasoning { "reasoning" } else { "standard" }
                                )),
                                thinking_variants,
                                thinking_budget: cat.thinking_budget(&m.id).map(|b| {
                                    mew_protocol::ThinkingBudgetInfo {
                                        min: b.min,
                                        max: b.max,
                                        step: b.step,
                                        default: b.default,
                                        by_effort: b.by_effort,
                                    }
                                }),
                                thinking_always_on,
                                context_window: Some(m.context_window),
                            });
                        }
                    }
                }
            }

            #[cfg(unix)]
            let update: Option<mew_daemon::ModelListUpdate> =
                if cred_pids.iter().any(|provider| provider == "antigravity") {
                    let mut refreshed = models.clone();
                    let cache = Arc::clone(&agy_models);
                    let pending = agy_models.refresh();
                    models.extend(agy_models.models());
                    pending.map(|pending| {
                        Box::pin(async move {
                            crate::setup::antigravity::wait_for_model_refresh(pending).await;
                            refreshed.extend(cache.models());
                            refreshed.sort_by(|a, b| {
                                a.provider.cmp(&b.provider).then(a.model.cmp(&b.model))
                            });
                            refreshed
                        }) as mew_daemon::ModelListUpdate
                    })
                } else {
                    None
                };
            #[cfg(not(unix))]
            let update = None;
            models.sort_by(|a, b| a.provider.cmp(&b.provider).then(a.model.cmp(&b.model)));
            (models, update)
        });

        // Model switcher: rebuilds the provider on the agent.
        let switcher: mew_daemon::ModelSwitcher = Arc::new(
            move |agent: &mut Agent, provider_id: &str, model_id: &str| {
                let cat_ref = (*cat_switcher).as_ref();
                let new_provider = build_session_provider(
                    &cfg_switcher,
                    cat_ref,
                    provider_id,
                    model_id,
                    raw2,
                    Some(agent.session_id),
                    #[cfg(unix)]
                    Some(&agy_models_switcher),
                )
                .context("build provider for model switch")?;
                crate::setup::agent::switch_session_model(
                    agent,
                    &cfg_switcher,
                    cat_ref,
                    new_provider,
                    provider_id,
                    model_id,
                    raw2,
                );
                apply_session_thinking(
                    agent,
                    cat_ref,
                    model_id,
                    None,
                    #[cfg(unix)]
                    Some(&agy_models_switcher),
                )?;
                if let Ok(mut state) = mew_config::load_state() {
                    let full_id = format!("{provider_id}/{model_id}");
                    state.last_provider = provider_id.to_string();
                    state.last_model = model_id.to_string();
                    state.recent_models.retain(|m| m != &full_id);
                    state.recent_models.insert(0, full_id);
                    state.recent_models.truncate(6);
                    let _ = mew_config::save_state(&state);
                }
                Ok((provider_id.to_string(), model_id.to_string()))
            },
        );

        server = server.with_model_management(switcher, lister);

        // Thinking variant setter: resolves a variant name via the catalog
        // and applies it to the agent's reasoning config. Returns the
        // canonical resolved name (a clamped/snapped `budget:<n>` for
        // numeric budgets) so the client can display what was applied.
        let cat_thinking = Arc::clone(&cat_for_models);
        let thinking_setter: mew_daemon::ThinkingSetter =
            Arc::new(move |agent: &mut Agent, model_id: &str, variant: &str| {
                apply_session_thinking(
                    agent,
                    (*cat_thinking).as_ref(),
                    model_id,
                    Some(variant),
                    #[cfg(unix)]
                    Some(&agy_models_thinking),
                )
            });
        server = server.with_thinking_setter(thinking_setter);
    }

    Ok(server)
}

#[allow(clippy::too_many_arguments)]
fn build_session_provider(
    cfg: &mew_config::Config,
    cat: Option<&mew_catalog::Catalog>,
    provider_id: &str,
    model_id: &str,
    raw: bool,
    session_id: Option<SessionId>,
    #[cfg(unix)] agy_models: Option<&crate::setup::antigravity::ModelCache>,
) -> Result<Arc<dyn mew_provider::Provider>> {
    #[cfg(unix)]
    if provider_id == "antigravity" {
        let default_effort =
            agy_models.and_then(|cache| cache.thinking_variants(model_id).into_iter().next());
        return crate::setup::providers::build_antigravity_provider(cfg, model_id, default_effort);
    }
    crate::setup::providers::build_provider(cfg, cat, provider_id, model_id, raw, session_id)
}

fn apply_session_thinking(
    agent: &mut Agent,
    catalog: Option<&mew_catalog::Catalog>,
    model: &str,
    variant: Option<&str>,
    #[cfg(unix)] agy_models: Option<&crate::setup::antigravity::ModelCache>,
) -> Result<Option<String>> {
    let off = variant.is_some_and(|name| matches!(name, "" | "none" | "off"));
    if off
        && catalog.is_some_and(|cat| {
            crate::setup::providers::provider_thinking_always_on(cat, &agent.provider_id, model)
        })
    {
        anyhow::bail!(
            "thinking cannot be turned off for model '{}' (choose a lower effort level instead)",
            model
        );
    }
    #[cfg(unix)]
    let resolved = if agent.provider_id == "antigravity" {
        let mut variants = agy_models
            .map(|cache| cache.thinking_variants(model))
            .unwrap_or_default();
        // Only fall back when the user/policy explicitly named a variant; when
        // variant is None before discovery completes, we cannot tell grouped
        // base IDs apart from standalone un-suffixed models like orchestrator.
        if variants.is_empty()
            && !off
            && variant.is_some()
            && agy_models.is_none_or(|cache| cache.is_empty())
        {
            variants = crate::setup::antigravity::EFFORT_SUFFIXES
                .into_iter()
                .map(str::to_owned)
                .collect();
        }
        crate::setup::antigravity::resolve_agy_reasoning(
            &variants,
            if off { Some("off") } else { variant },
        )
    } else {
        crate::setup::providers::resolve_reasoning(
            catalog,
            &agent.provider_id,
            model,
            if off { Some("off") } else { variant },
        )
    };
    #[cfg(not(unix))]
    let resolved = crate::setup::providers::resolve_reasoning(
        catalog,
        &agent.provider_id,
        model,
        if off { Some("off") } else { variant },
    );
    if let Some(variant) = variant.filter(|_| !off && resolved.is_none()) {
        anyhow::bail!(
            "thinking variant '{}' is unavailable for model '{}'",
            variant,
            model
        )
    }
    let (reasoning, name) = match resolved {
        Some((reasoning, name)) => (Some(reasoning), (!off).then_some(name)),
        None => (None, None),
    };
    agent.set_reasoning(reasoning);
    agent.set_active_thinking_variant(name.clone());
    Ok(name)
}

/// Run the daemon. Builds an agent per connection via `build_session_agent`.
/// Listens on the Unix socket (if `--socket` is set or by default) AND/OR
/// the TCP address (if `--port` is set). With neither flag, listens on the
/// default Unix socket.
///
/// If `fake_provider` is true, all real-provider setup is bypassed and
/// every connection gets a `FakeProvider`-backed agent. Used for tests
/// and offline demos.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_daemon(
    socket: Option<String>,
    port: Option<String>,
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
    pidfile: Option<String>,
) -> Result<()> {
    let (mut shutdown, signal_task) = monitor_shutdown()?;
    let Some(server) = build_daemon_server(
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
        shutdown.clone(),
    )
    .await?
    else {
        signal_task.abort();
        return Ok(());
    };
    let shutdown_tools = server.shutdown_tools.clone();
    let shutdown_session_mgr = server.session_manager.clone();
    let result = async {
        let pidfile = pidfile.unwrap_or_else(default_pidfile);
        write_local_status(Path::new(&pidfile), socket.as_deref(), port.as_deref())?;
        tokio::select! {
            result = run_local_server(server, socket, port) => result,
            _ = shutdown.wait_for(Option::is_some) => Ok(()),
        }
    }
    .await;
    shutdown_server_extensions(&shutdown_session_mgr).await;
    crate::setup::agent::shutdown_mcp_tools(&shutdown_tools).await;
    signal_task.abort();
    result
}

async fn run_local_server(
    server: mew_daemon::DaemonServer,
    socket: Option<String>,
    port: Option<String>,
) -> Result<()> {
    // Default to Unix socket at $XDG_RUNTIME_DIR/mew.sock or /tmp/mew.sock,
    // unless `--port` was given and `--socket` was not (in which case the
    // daemon is TCP-only).
    let socket_path = socket.clone().unwrap_or_else(default_socket_path);
    let use_unix = socket.is_some() || port.is_none();

    match (use_unix, port.as_deref()) {
        (true, Some(addr)) => {
            let parsed: std::net::SocketAddr = addr
                .parse()
                .with_context(|| format!("invalid --port address: {addr}"))?;
            let server_unix = server.clone_for_listener();
            tokio::try_join!(
                async move { server_unix.run(&socket_path).await },
                async move { server.run_tcp(parsed).await }
            )
            .map(|_| ())
        }
        (true, None) => server.run(&socket_path).await,
        (false, Some(addr)) => {
            let parsed: std::net::SocketAddr = addr
                .parse()
                .with_context(|| format!("invalid --port address: {addr}"))?;
            server.run_tcp(parsed).await
        }
        (false, None) => unreachable!("use_unix implies socket_path is meaningful"),
    }
}

// ---------------------------------------------------------------------------
// iroh remote access
// ---------------------------------------------------------------------------

/// Build a daemon server (same as `run_daemon`) but listen on iroh instead
/// of Unix socket / TCP. Used by `mew daemon --iroh`.
///
/// Reuses `build_daemon_server`'s server-building logic, then passes the
/// server components to `run_iroh` which binds an iroh endpoint.
#[cfg(feature = "iroh")]
pub(crate) async fn run_daemon_iroh(
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
    scoped: bool,
) -> Result<()> {
    eprintln!(
        "WARNING: iroh daemon mode exposes this daemon to paired remote devices. They may access sessions, files, commands, and permission requests."
    );
    let (mut shutdown, signal_task) = monitor_shutdown()?;
    let Some(server) = build_daemon_server(
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
        shutdown.clone(),
    )
    .await?
    else {
        signal_task.abort();
        return Ok(());
    };
    let shutdown_tools = server.shutdown_tools.clone();
    let shutdown_session_mgr = server.session_manager.clone();
    let result = async {
        let allowlist_path = mew_daemon::iroh_transport::default_allowlist_path();
        let secret_key_path = mew_daemon::iroh_transport::default_secret_key_path();
        info!(allowlist = %allowlist_path.display(), "starting iroh listener");

        let secret_key = mew_daemon::iroh_transport::load_or_create_secret_key(&secret_key_path)?;
        let listener = mew_daemon::iroh_transport::run_iroh(
            server.session_manager,
            server.groups_store,
            server.thinking_setter,
            server.auto_summary_enabled,
            mew_daemon::iroh_transport::IrohListenerConfig {
                allowlist_path,
                secret_key,
                remote_scope: scoped.then_some(mew_protocol::RemoteScope::Control),
                remote_token: None,
                remote_store: None,
                remote_mode: mew_daemon::remote::RemoteMode::Daemon,
                shutdown: Some(shutdown.clone()),
            },
        );
        tokio::pin!(listener);
        tokio::select! {
            result = &mut listener => result,
            _ = shutdown.wait_for(Option::is_some) => {
                let (result, ()) = tokio::join!(
                    tokio::time::timeout(std::time::Duration::from_secs(3), &mut listener),
                    crate::setup::agent::shutdown_mcp_tools(&shutdown_tools),
                );
                result.unwrap_or(Ok(()))
            }
        }
    }
    .await;
    shutdown_server_extensions(&shutdown_session_mgr).await;
    crate::setup::agent::shutdown_mcp_tools(&shutdown_tools).await;
    signal_task.abort();
    result
}

/// Run the local daemon and an authenticated iroh listener together. This is
/// the app/VPS remote mode; the local WebSocket remains available throughout.
#[cfg(feature = "iroh")]
pub(crate) async fn run_daemon_remote(
    socket: Option<String>,
    port: Option<String>,
    fake_provider: bool,
    provider_flag: &str,
    model_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
) -> Result<()> {
    eprintln!(
        "WARNING: remote access is enabled. A paired device can reach this daemon over the network; relay connections may be used when direct peer-to-peer access fails."
    );
    let (mut shutdown, signal_task) = monitor_shutdown()?;
    let Some(server) = build_daemon_server(
        fake_provider,
        provider_flag,
        model_flag,
        raw,
        mode,
        shutdown.clone(),
    )
    .await?
    else {
        signal_task.abort();
        return Ok(());
    };
    let shutdown_tools = server.shutdown_tools.clone();
    let shutdown_session_mgr = server.session_manager.clone();
    let result = async {
    let remote_server = server.clone_for_listener();
    let allowlist_path = mew_daemon::iroh_transport::default_allowlist_path();
    let secret_key_path = mew_daemon::iroh_transport::default_secret_key_path();
    let secret_key = mew_daemon::iroh_transport::load_or_create_secret_key(&secret_key_path)?;
    let remote_store = Arc::new(mew_daemon::remote::RemoteAccessStore::load(
        mew_daemon::remote::default_state_path(),
    )?);
    let remote_mode = std::env::var("MEW_REMOTE_MODE")
        .ok()
        .filter(|mode| mode.eq_ignore_ascii_case("desktop"))
        .map(|_| mew_daemon::remote::RemoteMode::Desktop)
        .unwrap_or(mew_daemon::remote::RemoteMode::Daemon);

    let controller = Arc::new(mew_daemon::remote::IrohRemoteController::new(
        server.session_manager.clone(),
        server.groups_store.clone(),
        server.thinking_setter.clone(),
        server.auto_summary_enabled.clone(),
        remote_store.clone(),
        secret_key.clone(),
        allowlist_path.clone(),
        remote_mode,
    ));
    let _ = server
        .session_manager
        .remote_devices
        .get_or_init(|| mew_daemon::remote::RemoteDeviceManager::Scoped(remote_store.clone()));
    let _ = server
        .session_manager
        .remote_controller
        .set(controller.clone());

    let local = run_local_server(server, socket, port);
    let (remote_shutdown_tx, remote_shutdown_rx) =
        tokio::sync::watch::channel(shutdown.borrow().as_ref().map(|_| 0));
    let mut shutdown_watch = shutdown.clone();
    let remote_shutdown_forwarder = remote_shutdown_tx.clone();
    tokio::spawn(async move {
        let _ = shutdown_watch.wait_for(Option::is_some).await;
        let _ = remote_shutdown_forwarder.send(Some(0));
    });
    let remote = mew_daemon::iroh_transport::run_iroh(
        remote_server.session_manager,
        remote_server.groups_store,
        remote_server.thinking_setter,
        remote_server.auto_summary_enabled,
        mew_daemon::iroh_transport::IrohListenerConfig {
            allowlist_path,
            secret_key,
            remote_scope: Some(mew_protocol::RemoteScope::Control),
            remote_token: None,
            remote_store: Some(remote_store.clone()),
            remote_mode,
            shutdown: Some(remote_shutdown_rx),
        },
    );

    let remote_store_for_task = remote_store.clone();
    let mut remote_task = tokio::spawn(async move {
        if let Err(error) = remote.await {
            tracing::error!(%error, "iroh remote listener stopped; local daemon remains available");
            let _ = remote_store_for_task.set_hosting(false, remote_mode, None);
        }
    });
    // Keep the controller able to create QR pairing invites while `--remote` owns the listener.
    controller.mark_running(remote_shutdown_tx);
        let result = tokio::select! {
            result = local => result,
            _ = shutdown.wait_for(Option::is_some) => Ok(()),
        };
    let _ = remote_store.set_hosting(false, remote_mode, None);
        let interrupted = shutdown.borrow().is_some();
        if interrupted {
            let _ = tokio::join!(
                tokio::time::timeout(std::time::Duration::from_secs(3), &mut remote_task),
                crate::setup::agent::shutdown_mcp_tools(&shutdown_tools),
            );
        }
    remote_task.abort();
    result
    }.await;
    shutdown_server_extensions(&shutdown_session_mgr).await;
    crate::setup::agent::shutdown_mcp_tools(&shutdown_tools).await;
    signal_task.abort();
    result
}

/// `mew pair` — create a short-lived, single-use remote invite.
///
/// The daemon must be running with `--remote`; this command only creates the
/// pairing record and prints a payload. It never opens a second listener or
/// authorizes the first peer that happens to connect.
#[cfg(feature = "iroh")]
pub(crate) async fn pair_cmd() -> Result<()> {
    eprintln!(
        "WARNING: this invite grants a remote device control access to the daemon. It expires in 120 seconds and can be used once."
    );
    let secret_key_path = mew_daemon::iroh_transport::default_secret_key_path();
    let secret_key = mew_daemon::iroh_transport::load_or_create_secret_key(&secret_key_path)?;
    let node_id_str = secret_key.public().to_string();
    let remote_store = Arc::new(mew_daemon::remote::RemoteAccessStore::load(
        mew_daemon::remote::default_state_path(),
    )?);
    if !remote_store.snapshot().enabled {
        anyhow::bail!(
            "remote access is not active; start `mew daemon --remote` before creating a pairing invite"
        );
    }
    let remote_token = remote_store.create_pairing(
        mew_protocol::RemoteScope::Control,
        mew_daemon::remote::unix_now(),
        120,
    )?;

    println!("Daemon NodeId: {node_id_str}");
    // Keep the mobile QR payload backward-compatible while carrying the
    // one-time credential required by the explicit remote endpoint.
    let payload = remote_invite_payload(&node_id_str, &remote_token);
    let qr = qrcode::QrCode::new(payload).context("generate QR code")?;
    let qr_string = qr
        .render::<qrcode::render::unicode::Dense1x2>()
        .light_color(qrcode::render::unicode::Dense1x2::Light)
        .dark_color(qrcode::render::unicode::Dense1x2::Dark)
        .build();
    println!("{qr_string}");

    eprintln!("\nTo connect manually, use this NodeId: {node_id_str}");
    eprintln!("The pairing token is embedded in the QR payload and is not persisted in plaintext.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Daemonization
// ---------------------------------------------------------------------------

/// Default socket path: `$XDG_RUNTIME_DIR/mew.sock` or `/tmp/mew.sock`.
pub(crate) fn default_socket_path() -> String {
    std::env::var("XDG_RUNTIME_DIR")
        .map(|d| format!("{d}/mew.sock"))
        .unwrap_or_else(|_| "/tmp/mew.sock".to_string())
}

/// Default PID file path: `$XDG_RUNTIME_DIR/mew.pid` or `/tmp/mew.pid`.
pub(crate) fn default_pidfile() -> String {
    std::env::var("XDG_RUNTIME_DIR")
        .map(|d| format!("{d}/mew.pid"))
        .unwrap_or_else(|_| "/tmp/mew.pid".to_string())
}

/// Default status file path: next to the pidfile. The daemon writes
/// `{version, pid, socket, port, started_at_unix}` here at startup;
/// `mew daemon --status` reads it for build/endpoint metadata while the
/// pidfile (or the status file's own pid) is the liveness source of truth.
fn status_path_for(pidfile: &Path) -> PathBuf {
    pidfile.with_file_name("mew.status.json")
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Write the daemon status file next to the pidfile at daemon startup.
/// Written before the listeners bind; a stale file with a dead pid is
/// reported as "not running" by `--status`, so a failed bind leaves no
/// misleading state.
pub(crate) fn write_local_status(
    pidfile: &Path,
    socket: Option<&str>,
    port: Option<&str>,
) -> Result<()> {
    // Mirror run_local_server's socket decision: an explicit --socket wins,
    // else the default Unix socket, unless --port alone made it TCP-only.
    let socket_path = match (socket.is_some() || port.is_none(), socket) {
        (true, Some(s)) => Some(s.to_string()),
        (true, None) => Some(default_socket_path()),
        (false, _) => None,
    };
    let status = serde_json::json!({
        "version": crate::version::git_rev(),
        "pid": std::process::id(),
        "socket": socket_path,
        "port": port,
        "started_at_unix": unix_now(),
    });
    let path = status_path_for(pidfile);
    std::fs::write(&path, serde_json::to_vec_pretty(&status)?)
        .with_context(|| format!("write daemon status file {}", path.display()))
}

fn human_age(total_secs: u64) -> String {
    if total_secs < 60 {
        format!("{total_secs}s ago")
    } else if total_secs < 3600 {
        format!("{}m {}s ago", total_secs / 60, total_secs % 60)
    } else {
        format!("{}h {}m ago", total_secs / 3600, total_secs % 3600 / 60)
    }
}

struct DaemonStatusMeta {
    version: String,
    pid: i32,
    socket: Option<String>,
    port: Option<String>,
    started_at_unix: i64,
}

fn read_status(statusfile: &Path) -> Option<DaemonStatusMeta> {
    let raw = std::fs::read_to_string(statusfile).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some(DaemonStatusMeta {
        version: v.get("version")?.as_str()?.to_string(),
        pid: v.get("pid")?.as_i64()? as i32,
        socket: v.get("socket").and_then(|s| s.as_str()).map(str::to_string),
        port: v.get("port").and_then(|s| s.as_str()).map(str::to_string),
        started_at_unix: v.get("started_at_unix")?.as_i64()?,
    })
}

fn read_pidfile(pidfile: &Path) -> Option<i32> {
    std::fs::read_to_string(pidfile).ok()?.trim().parse().ok()
}

/// Report daemon liveness and identity as a printable report. Returns
/// `(running, report)`, where `running` doubles as the process exit code
/// state so `mew daemon --status` can exit 0/1 directly.
///
/// The pidfile is the primary liveness source (which is what `--stop`
/// kills); the status file's pid is a fallback so a foreground daemon
/// that never wrote a pidfile is still found.
pub(crate) fn status_daemon(pidfile: &Path) -> Result<(bool, String)> {
    let statusfile = status_path_for(pidfile);

    let pid = read_pidfile(pidfile).or_else(|| read_status(&statusfile).map(|m| m.pid));
    let Some(pid) = pid else {
        return Ok((
            false,
            format!(
                "daemon: not running\npidfile: {} (not found)\n",
                pidfile.display()
            ),
        ));
    };

    let alive = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        None::<nix::sys::signal::Signal>,
    )
    .is_ok();
    if !alive {
        return Ok((
            false,
            format!(
                "daemon: not running (pid {pid} from {} no longer alive)\n",
                pidfile.display()
            ),
        ));
    }

    let mut out = format!("daemon: running\npid: {pid}\n");
    match read_status(&statusfile) {
        Some(meta) => {
            out.push_str(&format!("build: {}\n", meta.version));
            if let Some(socket) = meta.socket {
                out.push_str(&format!("socket: {socket}\n"));
            }
            if let Some(port) = meta.port {
                out.push_str(&format!("port: {port}\n"));
            }
            let age = unix_now().saturating_sub(meta.started_at_unix).max(0) as u64;
            out.push_str(&format!("started: {}\n", human_age(age)));
            let local = crate::version::git_rev();
            out.push_str(&format!("local binary build: {local}\n"));
            if local != meta.version {
                out.push_str(&format!(
                    "warning: daemon build ({}) differs from this binary ({local}); run `mew daemon --stop` to restart it\n",
                    meta.version
                ));
            }
        }
        None => {
            out.push_str(&format!(
                "build: unknown (no status file at {})\n",
                statusfile.display()
            ));
            out.push_str(&format!(
                "local binary build: {}\n",
                crate::version::git_rev()
            ));
            out.push_str(
                "warning: daemon predates the current binary; run `mew daemon --stop` to restart it on this build\n",
            );
        }
    }
    Ok((true, out))
}

/// Detach from the controlling terminal via the standard double-fork +
/// setsid pattern. After this returns, the process is a session leader
/// with no controlling terminal, immune to SIGHUP from logout.
///
/// If `log_file` is given, stdio is redirected there; otherwise to
/// `/dev/null`. The PID is written to `pidfile`.
pub(crate) fn daemonize(log_file: Option<&str>, pidfile: &str) -> Result<()> {
    use nix::unistd::{dup2, fork, setsid, ForkResult};
    use std::os::fd::AsRawFd;

    // Redirect stdio BEFORE forking. This way all processes (parent,
    // intermediate, daemon) have consistent FDs.
    let devnull = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .context("open /dev/null")?;

    let logfile = match log_file {
        Some(path) => std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .context("open log file")?,
        None => devnull.try_clone().context("clone /dev/null for stderr")?,
    };

    let null_fd = devnull.as_raw_fd();
    let log_fd = logfile.as_raw_fd();

    dup2(null_fd, 0).context("dup2 stdin")?;
    dup2(log_fd, 1).context("dup2 stdout")?;
    dup2(log_fd, 2).context("dup2 stderr")?;

    // Close the originals (they're now duplicated into 0/1/2).
    drop(devnull);
    drop(logfile);

    // First fork: parent exits, child continues.
    match unsafe { fork() }? {
        ForkResult::Parent { child } => {
            let _ = std::fs::write(pidfile, child.as_raw().to_string());
            std::process::exit(0);
        }
        ForkResult::Child => {}
    }

    // Become session leader.
    setsid()?;

    // Second fork: the real daemon can never re-acquire a terminal.
    match unsafe { fork() }? {
        ForkResult::Parent { child } => {
            let _ = std::fs::write(pidfile, child.as_raw().to_string());
            std::process::exit(0);
        }
        ForkResult::Child => {}
    }

    // Re-init tracing so logs go to stderr (which is now the log file).
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();

    Ok(())
}

/// Read a PID from the pidfile and send SIGTERM. Returns an error if the
/// file is missing or the process doesn't exist.
pub(crate) fn stop_daemon(pidfile: &str) -> Result<()> {
    let pid_path = Path::new(pidfile);
    let pid_str =
        std::fs::read_to_string(pid_path).with_context(|| format!("read pidfile {pidfile}"))?;
    let pid: i32 = pid_str
        .trim()
        .parse()
        .with_context(|| format!("parse PID from {pidfile}: {pid_str:?}"))?;

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGTERM,
    )
    .context("send SIGTERM")?;

    // Remove the pidfile and the status file.
    let _ = std::fs::remove_file(pid_path);
    let _ = std::fs::remove_file(status_path_for(pid_path));

    println!("daemon (PID {pid}) stopped");
    Ok(())
}

#[cfg(all(test, feature = "iroh"))]
mod tests {
    use super::remote_invite_payload;

    #[test]
    fn remote_invite_payload_carries_the_pairing_token() {
        assert_eq!(
            remote_invite_payload("node-1", "mew_invite"),
            "computer.mew.mew://node-1?token=mew_invite"
        );
    }
}

#[cfg(test)]
mod model_list_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires a signed-in local AGY and network"]
    async fn initial_model_request_includes_local_agy_discovery() {
        let mut cfg = mew_config::Config::default();
        cfg.antigravity.isolated = false;
        let server = build_daemon_server_with_config(
            Vec::new(),
            cfg,
            None,
            false,
            "antigravity",
            Some("gemini-4-argon-low".into()),
            false,
            mew_hooks::PermissionMode::Standard,
        )
        .unwrap();
        let (initial, update) = server.model_lister.unwrap()();
        let models = if initial.iter().any(|model| model.provider == "antigravity") {
            initial
        } else {
            tokio::time::timeout(
                std::time::Duration::from_secs(35),
                update.expect("AGY refresh not started"),
            )
            .await
            .expect("model discovery timed out")
        };
        assert!(models.iter().any(|model| model.provider == "antigravity"));
    }

    #[test]
    fn catalog_names_survive_daemon_model_listing() {
        // Isolate credential and session discovery in a child test process.
        if std::env::var_os("MEW_MODEL_NAME_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "commands::daemon::model_list_tests::catalog_names_survive_daemon_model_listing"])
                .env("MEW_MODEL_NAME_TEST_CHILD", "1")
                .env("MEW_CRED_MODEL_NAME_TEST_FIXTURE", "local-test-value")
                .env("MEW_SESSION_DIR", dir.path().join("sessions"))
                .env("MEW_CONFIG_DIR", dir.path().join("config"))
                .env("MEW_DATA_DIR", dir.path().join("data"))
                .output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let mut cfg = mew_config::Config::default();
        cfg.providers.clear();
        for provider in ["opencode-zen", "other"] {
            cfg.providers.insert(
                provider.into(),
                mew_config::ProviderConfig {
                    shape: "openai".into(),
                    credential_ref: "model-name-test-fixture".into(),
                    ..Default::default()
                },
            );
        }
        let mut catalog = mew_catalog::Catalog::empty();
        catalog.merge_local(
            serde_json::from_value(serde_json::json!([
                {"id":"snapshot", "provider":"opencode", "display_name":"Aurora"},
                {"id":"snapshot", "provider":"other", "display_name":"Swift"},
                {"id":"legacy", "provider":"other"}
            ]))
            .unwrap(),
        );
        let server = build_daemon_server_with_config(
            Vec::new(),
            cfg,
            Some(catalog),
            false,
            "opencode-zen",
            Some("snapshot".into()),
            false,
            mew_hooks::PermissionMode::Standard,
        )
        .unwrap();
        let (models, _) = server.model_lister.unwrap()();
        let values = models
            .iter()
            .map(|model| {
                (
                    model.id.as_str(),
                    model.provider.as_str(),
                    model.model.as_str(),
                    model.display_name.as_deref(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            values,
            vec![
                (
                    "opencode-zen/snapshot",
                    "opencode-zen",
                    "snapshot",
                    Some("Aurora")
                ),
                ("other/legacy", "other", "legacy", None),
                ("other/snapshot", "other", "snapshot", Some("Swift")),
            ]
        );
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    /// Create an isolated pidfile/statusfile pair in a fresh temp dir.
    /// Returns `(dir, pidfile, statusfile)`.
    fn tmp_files(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("mew-status-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("mew.pid");
        let statusfile = status_path_for(&pidfile);
        (dir, pidfile, statusfile)
    }

    #[test]
    fn status_file_sits_next_to_pidfile() {
        assert_eq!(
            status_path_for(Path::new("/tmp/foo/mew.pid")),
            Path::new("/tmp/foo/mew.status.json")
        );
    }

    #[test]
    fn not_running_when_pidfile_missing() {
        let (dir, pidfile, _) = tmp_files("missing");
        let (running, report) = status_daemon(&pidfile).unwrap();
        assert!(!running);
        assert!(report.contains("daemon: not running"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_running_when_pid_dead() {
        let (dir, pidfile, _) = tmp_files("dead");
        // 999999999 is not a live process in practice.
        std::fs::write(&pidfile, "999999999\n").unwrap();
        let (running, report) = status_daemon(&pidfile).unwrap();
        assert!(!running);
        assert!(report.contains("no longer alive"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_reports_version_endpoints_and_local_build() {
        let (dir, pidfile, statusfile) = tmp_files("running");
        // Our own pid is alive, so the liveness probe says "running".
        std::fs::write(&pidfile, format!("{}\n", std::process::id())).unwrap();
        let status = serde_json::json!({
            "version": "0000000",
            "pid": std::process::id(),
            "socket": "/tmp/mew.sock",
            "port": "127.0.0.1:1234",
            "started_at_unix": 0,
        });
        std::fs::write(&statusfile, serde_json::to_vec(&status).unwrap()).unwrap();

        let (running, report) = status_daemon(&pidfile).unwrap();
        assert!(running);
        assert!(report.contains("daemon: running"));
        assert!(report.contains("build: 0000000"));
        assert!(report.contains("socket: /tmp/mew.sock"));
        assert!(report.contains("port: 127.0.0.1:1234"));
        assert!(report.contains("started:"));
        let local = crate::version::git_rev();
        assert!(report.contains(&format!("local binary build: {local}")));
        if local != "0000000" {
            assert!(report.contains("mew daemon --stop"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_without_status_file_reports_unknown_build_and_restart_hint() {
        let (dir, pidfile, _) = tmp_files("nostatus");
        std::fs::write(&pidfile, format!("{}\n", std::process::id())).unwrap();

        let (running, report) = status_daemon(&pidfile).unwrap();
        assert!(running);
        assert!(report.contains("build: unknown"));
        assert!(report.contains("mew daemon --stop"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_file_roundtrips_through_write_local_status() {
        let (dir, _pidfile, _) = tmp_files("roundtrip");
        let pidfile = dir.join("custom.pid");
        write_local_status(&pidfile, Some("/tmp/custom.sock"), None).unwrap();
        let meta = read_status(&status_path_for(&pidfile)).expect("status file readable");
        assert_eq!(meta.version, crate::version::git_rev());
        assert_eq!(meta.pid, std::process::id() as i32);
        assert_eq!(meta.socket.as_deref(), Some("/tmp/custom.sock"));
        assert!(meta.port.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[path = "daemon_extension_tests.rs"]
mod extension_tests;

#[cfg(test)]
#[path = "daemon_policy_tests.rs"]
mod policy_tests;
