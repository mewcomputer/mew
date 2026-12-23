//! JSONL support process for desktop shells. The daemon and theme rules stay in Rust.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use mew_client_core::{DaemonId, DaemonRegistry};
use mew_desktop_supervisor::{DesktopSupervisor, SupervisorConfig};
use mew_tui::theme::Theme;
use mew_web_bridge::DesktopRelayRoutes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

const DEFAULT_DAEMON_PORT: u16 = 25566;
const MAX_REQUEST_BYTES: usize = 16_384;
const LOCAL_NODE_ID: &str = "local";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopNode {
    id: String,
    name: String,
    kind: &'static str,
    websocket_url: String,
    added_at: u64,
    last_connected_at: Option<u64>,
    last_known_version: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    daemon_url: String,
    websocket_url: String,
    theme_mode: ThemeMode,
    light_theme: String,
    dark_theme: String,
    themes: Vec<HostTheme>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recent_models: Vec<String>,
    iroh_supported: bool,
    nodes: Vec<DesktopNode>,
}

#[derive(Serialize)]
struct HostTheme {
    id: String,
    mode: &'static str,
    css: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ThemeMode {
    System,
    Light,
    Dark,
}

impl Bootstrap {
    fn load(daemon_url: String, websocket_url: String, nodes: Vec<DesktopNode>) -> Self {
        let state = mew_config::load_state().unwrap_or_default();
        Self {
            daemon_url,
            websocket_url,
            theme_mode: match state.desktop_theme_mode.as_str() {
                "light" => ThemeMode::Light,
                "dark" => ThemeMode::Dark,
                _ => ThemeMode::System,
            },
            light_theme: if state.desktop_light_theme.is_empty() {
                "codex-light".into()
            } else {
                state.desktop_light_theme
            },
            dark_theme: if state.desktop_dark_theme.is_empty() {
                "codex-dark".into()
            } else {
                state.desktop_dark_theme
            },
            themes: Theme::list_available()
                .into_iter()
                .map(|id| {
                    let theme = Theme::load(&id);
                    HostTheme {
                        id,
                        mode: if theme.mode == mew_tui::theme::ThemeMode::Light {
                            "light"
                        } else {
                            "dark"
                        },
                        css: theme.css_variables(),
                    }
                })
                .collect(),
            recent_models: state.recent_models,
            iroh_supported: cfg!(feature = "iroh"),
            nodes,
        }
    }

    fn set_theme_with(
        &mut self,
        theme_mode: ThemeMode,
        light_theme: String,
        dark_theme: String,
        persist: impl FnOnce(ThemeMode, &str, &str) -> Result<()>,
    ) -> Result<()> {
        for id in [&light_theme, &dark_theme] {
            anyhow::ensure!(
                self.themes.iter().any(|theme| &theme.id == id),
                "unknown theme: {id}"
            );
        }
        persist(theme_mode, &light_theme, &dark_theme)?;
        self.theme_mode = theme_mode;
        self.light_theme = light_theme;
        self.dark_theme = dark_theme;
        Ok(())
    }
}

fn persist_theme_state(theme_mode: ThemeMode, light_theme: &str, dark_theme: &str) -> Result<()> {
    let mut state = mew_config::load_state()?;
    state.desktop_theme_mode = match theme_mode {
        ThemeMode::System => "system",
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    }
    .into();
    state.desktop_light_theme = light_theme.to_owned();
    state.desktop_dark_theme = dark_theme.to_owned();
    mew_config::save_state(&state)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    id: Value,
    request: HostRequest,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum HostRequest {
    Bootstrap {},
    SetTheme {
        theme_mode: ThemeMode,
        light_theme: String,
        dark_theme: String,
    },
    ListNodes {},
    AddNode {
        payload: String,
        #[serde(default)]
        name: Option<String>,
    },
    RenameNode {
        node_id: String,
        name: String,
    },
    RemoveNode {
        node_id: String,
    },
}

struct DesktopNodes {
    local_ws_url: String,
    registry: Arc<Mutex<DaemonRegistry>>,
    routes: Option<DesktopRelayRoutes>,
    #[cfg(feature = "iroh")]
    key_path: std::path::PathBuf,
    #[cfg(feature = "iroh")]
    endpoint: Arc<tokio::sync::OnceCell<iroh::Endpoint>>,
}

impl DesktopNodes {
    fn new(
        local_ws_url: String,
        registry: Arc<Mutex<DaemonRegistry>>,
        routes: Option<DesktopRelayRoutes>,
        #[cfg(feature = "iroh")] key_path: std::path::PathBuf,
    ) -> Self {
        let nodes = Self {
            local_ws_url,
            registry,
            routes,
            #[cfg(feature = "iroh")]
            key_path,
            #[cfg(feature = "iroh")]
            endpoint: Arc::new(tokio::sync::OnceCell::new()),
        };
        let existing = nodes.registry.lock().expect("desktop registry lock").list();
        for entry in existing {
            nodes.register_route(&entry.node_id);
        }
        nodes
    }

    fn route_key(node_id: &str) -> String {
        format!("node/{node_id}")
    }

    fn ws_url_for(&self, node_id: &str) -> String {
        if node_id == LOCAL_NODE_ID {
            return self.local_ws_url.clone();
        }
        match &self.routes {
            Some(routes) => routes.url_for(&Self::route_key(node_id)),
            None => format!("ws://127.0.0.1:0/node/{node_id}"),
        }
    }

    fn list(&self) -> Vec<DesktopNode> {
        let mut nodes = vec![DesktopNode {
            id: LOCAL_NODE_ID.into(),
            name: "This computer".into(),
            kind: "local",
            websocket_url: self.local_ws_url.clone(),
            added_at: 0,
            last_connected_at: None,
            last_known_version: None,
        }];
        let entries = self.registry.lock().expect("desktop registry lock").list();
        for entry in entries {
            let websocket_url = self.ws_url_for(&entry.node_id);
            nodes.push(DesktopNode {
                id: entry.node_id,
                name: entry.name,
                kind: "remote",
                websocket_url,
                added_at: entry.added_at,
                last_connected_at: entry.last_connected_at,
                last_known_version: entry.last_known_version,
            });
        }
        nodes
    }

    fn register_route(&self, node_id: &str) {
        let Some(routes) = &self.routes else {
            return;
        };
        #[cfg(feature = "iroh")]
        {
            let route_key = Self::route_key(node_id);
            let node_id = node_id.to_owned();
            let registry = self.registry.clone();
            let endpoint = self.endpoint.clone();
            let key_path = self.key_path.clone();
            let handler: mew_web_bridge::UpstreamHandler = Arc::new(move |browser| {
                let node_id = node_id.clone();
                let registry = registry.clone();
                let endpoint = endpoint.clone();
                let key_path = key_path.clone();
                Box::pin(async move {
                    bridge_iroh_peer(browser, &node_id, registry, endpoint, key_path).await;
                })
            });
            routes.register_upstream(&route_key, handler);
        }
        #[cfg(not(feature = "iroh"))]
        {
            let _ = (routes, node_id);
        }
    }

    fn add(&self, payload: &str, name: Option<String>) -> Result<DesktopNode> {
        #[cfg(not(feature = "iroh"))]
        {
            let _ = (payload, name);
            anyhow::bail!("this desktop build was compiled without iroh support");
        }
        #[cfg(feature = "iroh")]
        {
            let info = mew_client_core::parse_dial_info(payload)?;
            let label = name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .or(info.name)
                .unwrap_or_else(|| {
                    let short = &info.node_id[..info.node_id.len().min(8)];
                    format!("Machine {short}")
                });
            let id = {
                let mut reg = self.registry.lock().expect("desktop registry lock");
                match info.pairing_token {
                    Some(token) => reg.add_with_token(info.node_id.clone(), label, token),
                    None => reg.add(info.node_id.clone(), label),
                }
            };
            self.register_route(&id.node_id);
            let node = self
                .list()
                .into_iter()
                .find(|node| node.id == id.node_id)
                .context("added node missing from registry")?;
            Ok(node)
        }
    }

    fn rename(&self, node_id: &str, name: String) -> Result<Vec<DesktopNode>> {
        anyhow::ensure!(node_id != LOCAL_NODE_ID, "cannot rename the local machine");
        self.registry
            .lock()
            .expect("desktop registry lock")
            .rename(
                &DaemonId {
                    node_id: node_id.to_owned(),
                },
                name,
            )?;
        Ok(self.list())
    }

    fn remove(&self, node_id: &str) -> Result<Vec<DesktopNode>> {
        anyhow::ensure!(node_id != LOCAL_NODE_ID, "cannot remove the local machine");
        self.registry
            .lock()
            .expect("desktop registry lock")
            .remove(&DaemonId {
                node_id: node_id.to_owned(),
            });
        if let Some(routes) = &self.routes {
            routes.unregister(&Self::route_key(node_id));
        }
        Ok(self.list())
    }
}

#[cfg(feature = "iroh")]
async fn bridge_iroh_peer<S>(
    browser: mew_web_bridge::DesktopRelayStream<S>,
    node_id: &str,
    registry: Arc<Mutex<DaemonRegistry>>,
    endpoint_cell: Arc<tokio::sync::OnceCell<iroh::Endpoint>>,
    key_path: std::path::PathBuf,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let result: Result<_> = async {
        let endpoint = endpoint_cell
            .get_or_try_init(|| async move {
                let secret_key = mew_daemon::iroh_transport::load_or_create_secret_key(&key_path)?;
                let ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
                    .secret_key(secret_key)
                    .alpns(vec![mew_client_core::MEW_ALPN.to_vec()])
                    .bind()
                    .await
                    .context("bind desktop iroh endpoint")?;
                tokio::time::timeout(Duration::from_secs(15), ep.online())
                    .await
                    .map_err(|_| {
                        anyhow::anyhow!("iroh endpoint failed to come online within 15s")
                    })?;
                Ok::<_, anyhow::Error>(ep)
            })
            .await?;

        let pairing_token = registry
            .lock()
            .expect("desktop registry lock")
            .get(&DaemonId {
                node_id: node_id.to_owned(),
            })
            .and_then(|entry| entry.pairing_token.clone());

        let ws = mew_client_core::dial_iroh_remote(
            endpoint,
            node_id,
            pairing_token.clone(),
            "mew desktop",
        )
        .await?;

        let daemon_id = DaemonId {
            node_id: node_id.to_owned(),
        };
        {
            let mut reg = registry.lock().expect("desktop registry lock");
            if pairing_token.is_some() {
                let _ = reg.clear_pairing_token(&daemon_id);
            }
            reg.touch(&daemon_id, None);
        }

        Ok(ws)
    }
    .await;

    match result {
        Ok(ws) => mew_web_bridge::pump_ws(browser, ws).await,
        Err(error) => mew_web_bridge::send_error_and_close(browser, error.to_string()).await,
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply<'a> {
    Bootstrap { id: Value, result: &'a Bootstrap },
    Saved { id: Value, result: Value },
    Error { id: Value, error: String },
}

fn parse(input: &[u8]) -> std::result::Result<Envelope, (Value, String)> {
    let value: Value =
        serde_json::from_slice(input).map_err(|error| (Value::Null, error.to_string()))?;
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    if !id.is_u64()
        && !id
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.len() <= 128)
    {
        return Err((
            Value::Null,
            "request id must be an unsigned integer or a nonempty string".into(),
        ));
    }
    serde_json::from_value(value).map_err(|error| (id, error.to_string()))
}

async fn write(output: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    output.write_all(&bytes).await?;
    output.flush().await?;
    Ok(())
}

/// Drain an oversized line without retaining its bytes, preserving the next frame.
async fn read(
    input: &mut (impl AsyncBufRead + Unpin),
    bytes: &mut Vec<u8>,
) -> Result<Option<bool>> {
    bytes.clear();
    let mut oversized = false;
    loop {
        let available = input.fill_buf().await?;
        if available.is_empty() {
            return Ok((oversized || !bytes.is_empty()).then_some(oversized));
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        let count = end.unwrap_or(available.len());
        if !oversized {
            if bytes.len() + count > MAX_REQUEST_BYTES {
                oversized = true;
                bytes.clear();
            } else {
                bytes.extend_from_slice(&available[..count]);
            }
        }
        input.consume(count + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(Some(oversized));
        }
    }
}

async fn requests(
    bootstrap: Bootstrap,
    nodes: Arc<DesktopNodes>,
    output: tokio::io::Stdout,
) -> Result<()> {
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    requests_with(bootstrap, nodes, input, output, persist_theme_state).await
}

async fn requests_with(
    mut bootstrap: Bootstrap,
    nodes: Arc<DesktopNodes>,
    mut input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    mut persist: impl FnMut(ThemeMode, &str, &str) -> Result<()>,
) -> Result<()> {
    let mut bytes = Vec::new();
    while let Some(oversized) = read(&mut input, &mut bytes).await? {
        let reply = if oversized {
            Reply::Error {
                id: Value::Null,
                error: "desktop request exceeds 16 KiB".into(),
            }
        } else {
            match parse(&bytes) {
                Err((id, error)) => Reply::Error { id, error },
                Ok(Envelope { id, request }) => match request {
                    HostRequest::Bootstrap {} => {
                        bootstrap.nodes = nodes.list();
                        Reply::Bootstrap {
                            id,
                            result: &bootstrap,
                        }
                    }
                    HostRequest::SetTheme {
                        theme_mode,
                        light_theme,
                        dark_theme,
                    } => match bootstrap.set_theme_with(
                        theme_mode,
                        light_theme,
                        dark_theme,
                        &mut persist,
                    ) {
                        Ok(()) => Reply::Saved {
                            id,
                            result: serde_json::json!({}),
                        },
                        Err(error) => Reply::Error {
                            id,
                            error: error.to_string(),
                        },
                    },
                    HostRequest::ListNodes {} => Reply::Saved {
                        id,
                        result: serde_json::to_value(nodes.list()).unwrap_or(Value::Array(vec![])),
                    },
                    HostRequest::AddNode { payload, name } => match nodes.add(&payload, name) {
                        Ok(node) => {
                            bootstrap.nodes = nodes.list();
                            Reply::Saved {
                                id,
                                result: serde_json::json!({ "node": node, "nodes": bootstrap.nodes }),
                            }
                        }
                        Err(error) => Reply::Error {
                            id,
                            error: error.to_string(),
                        },
                    },
                    HostRequest::RenameNode { node_id, name } => {
                        match nodes.rename(&node_id, name) {
                            Ok(updated) => {
                                bootstrap.nodes = updated;
                                Reply::Saved {
                                    id,
                                    result: serde_json::json!({ "nodes": bootstrap.nodes }),
                                }
                            }
                            Err(error) => Reply::Error {
                                id,
                                error: error.to_string(),
                            },
                        }
                    }
                    HostRequest::RemoveNode { node_id } => match nodes.remove(&node_id) {
                        Ok(updated) => {
                            bootstrap.nodes = updated;
                            Reply::Saved {
                                id,
                                result: serde_json::json!({ "nodes": bootstrap.nodes }),
                            }
                        }
                        Err(error) => Reply::Error {
                            id,
                            error: error.to_string(),
                        },
                    },
                },
            }
        };
        write(&mut output, &reply).await?;
    }
    Ok(())
}

pub async fn run() -> Result<()> {
    let mut config = SupervisorConfig::from_env()?;
    if config.local_port == 0 {
        config.local_port = DEFAULT_DAEMON_PORT;
    }
    if config.daemon_binary.is_none() {
        config.daemon_binary = Some(std::env::current_exe().context("resolve daemon executable")?);
    }
    let (supervisor, endpoint) = tokio::task::spawn_blocking(move || {
        let mut supervisor = DesktopSupervisor::new(config);
        let endpoint = supervisor.connect_or_launch()?;
        Ok::<_, anyhow::Error>((supervisor, endpoint))
    })
    .await??;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let app_url = format!("http://{}/", listener.local_addr()?);
    let daemon_port = mew_protocol::local_auth::loopback_port(&endpoint.websocket_url);
    let token_provider: mew_web_bridge::TokenProvider =
        Arc::new(move || daemon_port.and_then(mew_protocol::local_auth::read_local_tcp_token));
    let relay = mew_web_bridge::DesktopRelay::bind_with_token_provider(
        endpoint.websocket_url.clone(),
        "mew://app",
        Some(token_provider),
    )?;
    let routes = relay.routes();
    let cfg_dir = mew_config::config_dir();
    let registry = Arc::new(Mutex::new(DaemonRegistry::load(
        cfg_dir.join("desktop_daemons.json"),
    )?));
    let nodes = Arc::new(DesktopNodes::new(
        relay.url().to_owned(),
        registry,
        Some(routes),
        #[cfg(feature = "iroh")]
        cfg_dir.join("desktop_iroh_key"),
    ));
    let bootstrap = Bootstrap::load(endpoint.websocket_url, relay.url().to_owned(), nodes.list());
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Ready<'a> {
        r#type: &'static str,
        app_url: &'a str,
        bootstrap: &'a Bootstrap,
    }
    let mut output = tokio::io::stdout();
    write(
        &mut output,
        &Ready {
            r#type: "ready",
            app_url: &app_url,
            bootstrap: &bootstrap,
        },
    )
    .await?;
    let result = tokio::select! {
        result = mew_web_bridge::serve_assets(listener, mew_session::session_dir()) => result.context("desktop UI asset server stopped"),
        result = relay.run() => result.context("desktop UI WebSocket relay stopped"),
        result = requests(bootstrap, nodes, output) => result,
    };
    drop(supervisor);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_nodes(tmp: &tempfile::TempDir) -> Arc<DesktopNodes> {
        let registry = Arc::new(Mutex::new(
            DaemonRegistry::load(tmp.path().join("desktop_daemons.json")).unwrap(),
        ));
        Arc::new(DesktopNodes::new(
            "ws://127.0.0.1:34568/relay".into(),
            registry,
            None,
            #[cfg(feature = "iroh")]
            tmp.path().join("desktop_iroh_key"),
        ))
    }

    fn sample_bootstrap(nodes: &DesktopNodes) -> Bootstrap {
        Bootstrap {
            daemon_url: "ws://127.0.0.1:25566".into(),
            websocket_url: "ws://127.0.0.1:34568/relay".into(),
            theme_mode: ThemeMode::System,
            light_theme: "codex-light".into(),
            dark_theme: "codex-dark".into(),
            themes: vec![
                HostTheme {
                    id: "codex-light".into(),
                    mode: "light",
                    css: "--background: #ffffff;".into(),
                },
                HostTheme {
                    id: "codex-dark".into(),
                    mode: "dark",
                    css: "--background: #181818;".into(),
                },
                HostTheme {
                    id: "desktop-test".into(),
                    mode: "light",
                    css: "--background: #123456;".into(),
                },
                HostTheme {
                    id: "nord".into(),
                    mode: "dark",
                    css: "--background: #2e3440;".into(),
                },
            ],
            recent_models: vec![],
            iroh_supported: cfg!(feature = "iroh"),
            nodes: nodes.list(),
        }
    }

    async fn run_lines(
        bootstrap: Bootstrap,
        nodes: Arc<DesktopNodes>,
        lines: &[String],
        persist: impl FnMut(ThemeMode, &str, &str) -> Result<()>,
    ) -> Vec<Value> {
        let mut raw = String::new();
        for line in lines {
            raw.push_str(line);
            raw.push('\n');
        }
        let mut output = Vec::new();
        requests_with(
            bootstrap,
            nodes,
            std::io::Cursor::new(raw),
            &mut output,
            persist,
        )
        .await
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn malformed_requests_do_not_change_theme_state_and_do_not_break_later_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let nodes = sample_nodes(&tmp);
        let bootstrap = sample_bootstrap(&nodes);
        let initial = serde_json::to_value(&bootstrap).unwrap();
        let mut boundary = json!({"id":8,"request":{"type":"bootstrap"}}).to_string();
        boundary.extend(std::iter::repeat_n(' ', MAX_REQUEST_BYTES - boundary.len()));
        let oversized = format!("{boundary} ");

        let lines = vec![
            json!({"id":7,"request":{"type":"set_theme","themeMode":"automatic","lightTheme":"codex-light","darkTheme":"nord"}}).to_string(),
            json!({"id":7,"request":{"type":"set_theme","themeMode":"dark","lightTheme":"missing-theme","darkTheme":"nord"}}).to_string(),
            json!({"id":7,"request":{"type":"set_theme","themeMode":"dark","lightTheme":"codex-light","darkTheme":"nord","extra":true}}).to_string(),
            json!({"id":7,"request":{"type":"bootstrap","extra":true}}).to_string(),
            json!({"id":7,"request":{"type":"unsupported"}}).to_string(),
            "not json".into(),
            boundary,
            oversized,
            json!({"id":{},"request":{"type":"bootstrap"}}).to_string(),
            json!({"request":{"type":"bootstrap"}}).to_string(),
            json!({"id":7,"request":{"type":"bootstrap"},"extra":true}).to_string(),
            json!({"id":7}).to_string(),
            json!({"id":9,"request":{"type":"bootstrap"}}).to_string(),
        ];

        let mut persisted = 0usize;
        let replies = run_lines(bootstrap, nodes, &lines, |_, _, _| {
            persisted += 1;
            Ok(())
        })
        .await;

        assert_eq!(replies.len(), lines.len());
        for reply in &replies[0..5] {
            assert_eq!(reply["id"], 7);
            assert!(reply["error"].is_string(), "{reply}");
            assert!(reply.get("result").is_none());
        }
        assert_eq!(replies[5]["id"], Value::Null);
        assert!(reply_has_error(&replies[5]));
        assert_eq!(replies[6], json!({"id":8,"result":initial}));
        assert!(replies[7]["error"].as_str().unwrap().contains("16 KiB"));
        for reply in &replies[8..12] {
            assert!(reply_has_error(reply), "{reply}");
        }
        assert_eq!(replies[12], json!({"id":9,"result":initial}));
        assert_eq!(persisted, 0);
    }

    fn reply_has_error(value: &Value) -> bool {
        value["error"].is_string()
    }

    #[tokio::test]
    async fn failed_theme_persistence_keeps_the_live_bootstrap_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let nodes = sample_nodes(&tmp);
        let bootstrap = sample_bootstrap(&nodes);
        let initial = serde_json::to_value(&bootstrap).unwrap();
        let lines = vec![
            json!({"id":1,"request":{"type":"set_theme","themeMode":"light","lightTheme":"desktop-test","darkTheme":"nord"}}).to_string(),
            json!({"id":2,"request":{"type":"bootstrap"}}).to_string(),
        ];
        let replies = run_lines(bootstrap, nodes, &lines, |_, _, _| {
            anyhow::bail!("simulated persistence failure")
        })
        .await;

        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["id"], 1);
        assert!(replies[0]["error"]
            .as_str()
            .unwrap()
            .contains("simulated persistence failure"));
        assert_eq!(replies[1], json!({"id":2,"result":initial}));
    }

    #[cfg(feature = "iroh")]
    #[tokio::test]
    async fn desktop_nodes_add_rename_remove_and_protect_local() {
        let tmp = tempfile::tempdir().unwrap();
        let nodes = sample_nodes(&tmp);
        let bootstrap = sample_bootstrap(&nodes);
        let key = iroh::SecretKey::generate().public().to_string();
        let payload = format!("computer.mew.mew://{key}?token=secret123");
        let lines = vec![
            json!({"id":1,"request":{"type":"add_node","payload":payload,"name":"Studio Mac"}})
                .to_string(),
            json!({"id":2,"request":{"type":"rename_node","nodeId":key,"name":"Work Mac"}})
                .to_string(),
            json!({"id":3,"request":{"type":"rename_node","nodeId":"local","name":"Nope"}})
                .to_string(),
            json!({"id":4,"request":{"type":"remove_node","nodeId":"local"}}).to_string(),
            json!({"id":5,"request":{"type":"remove_node","nodeId":key}}).to_string(),
        ];
        let replies = run_lines(bootstrap, nodes, &lines, |_, _, _| Ok(())).await;
        assert_eq!(replies[0]["result"]["node"]["id"], key);
        assert_eq!(replies[0]["result"]["node"]["name"], "Studio Mac");
        assert_eq!(replies[1]["result"]["nodes"][1]["name"], "Work Mac");
        assert!(reply_has_error(&replies[2]));
        assert!(reply_has_error(&replies[3]));
        assert_eq!(replies[4]["result"]["nodes"].as_array().unwrap().len(), 1);
    }
}
