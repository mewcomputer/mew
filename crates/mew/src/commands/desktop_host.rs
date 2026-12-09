//! JSONL support process for desktop shells. The daemon and theme rules stay in Rust.

use anyhow::{Context, Result};
use mew_desktop_supervisor::{DesktopSupervisor, SupervisorConfig};
use mew_tui::theme::Theme;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

const DEFAULT_DAEMON_PORT: u16 = 25566;
const MAX_REQUEST_BYTES: usize = 16_384;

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
    fn load(daemon_url: String, websocket_url: String) -> Self {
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

async fn requests(bootstrap: Bootstrap, output: tokio::io::Stdout) -> Result<()> {
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    requests_with(bootstrap, input, output, persist_theme_state).await
}

async fn requests_with(
    mut bootstrap: Bootstrap,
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
                    HostRequest::Bootstrap {} => Reply::Bootstrap {
                        id,
                        result: &bootstrap,
                    },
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
    let relay = mew_web_bridge::DesktopRelay::bind(endpoint.websocket_url.clone(), "mew://app")?;
    let bootstrap = Bootstrap::load(endpoint.websocket_url, relay.url().to_owned());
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
        result = mew_web_bridge::serve_assets(listener) => result.context("desktop UI asset server stopped"),
        result = relay.run() => result.context("desktop UI WebSocket relay stopped"),
        result = requests(bootstrap, output) => result,
    };
    drop(supervisor);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_bootstrap() -> Bootstrap {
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
        }
    }

    async fn run_lines(
        bootstrap: Bootstrap,
        lines: &[String],
        persist: impl FnMut(ThemeMode, &str, &str) -> Result<()>,
    ) -> Vec<Value> {
        let mut raw = String::new();
        for line in lines {
            raw.push_str(line);
            raw.push('\n');
        }
        let mut output = Vec::new();
        requests_with(bootstrap, std::io::Cursor::new(raw), &mut output, persist)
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
        let bootstrap = sample_bootstrap();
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
        let replies = run_lines(bootstrap, &lines, |_, _, _| {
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
        assert!(replies[5]["error"].is_string());
        assert_eq!(replies[6], json!({"id":8,"result":initial}));
        assert!(replies[7]["error"].as_str().unwrap().contains("16 KiB"));
        for reply in &replies[8..12] {
            assert!(reply["error"].is_string(), "{reply}");
        }
        assert_eq!(replies[12], json!({"id":9,"result":initial}));
        assert_eq!(persisted, 0);
    }

    #[tokio::test]
    async fn failed_theme_persistence_keeps_the_live_bootstrap_unchanged() {
        let bootstrap = sample_bootstrap();
        let initial = serde_json::to_value(&bootstrap).unwrap();
        let lines = vec![
            json!({"id":1,"request":{"type":"set_theme","themeMode":"light","lightTheme":"desktop-test","darkTheme":"nord"}}).to_string(),
            json!({"id":2,"request":{"type":"bootstrap"}}).to_string(),
        ];
        let replies = run_lines(bootstrap, &lines, |_, _, _| {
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
}
