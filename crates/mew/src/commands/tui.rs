//! TUI command implementations extracted from `main.rs`.
//!
//! These functions own the terminal UI lifecycle: starting the TUI event loop
//! (`run_tui`), connecting to a daemon frontend (`chat_with_daemon`), and
//! small helpers for mouse capture, clipboard, and context file display.

use anyhow::{Context, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long to wait for a spawned daemon to become healthy before giving up.
const DAEMON_STARTUP_TIMEOUT: Duration = mew_desktop_supervisor::DAEMON_STARTUP_TIMEOUT;
const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[cfg(test)]
#[test]
fn daemon_startup_timeout_leaves_room_for_mcp_discovery() {
    assert!(DAEMON_STARTUP_TIMEOUT >= mew_mcp::MCP_DISCOVERY_TIMEOUT + Duration::from_secs(10));
}

#[cfg(test)]
#[test]
fn socket_directory_rejects_non_utf8_paths() {
    use std::os::unix::ffi::OsStringExt;
    let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/mew-\xff".to_vec()));
    assert!(!socket_directory_usable(&path));
    assert!(socket_directory_usable(std::path::Path::new(
        "/tmp/mew-test"
    )));
}

/// Run the TUI connected to a mew daemon. The daemon owns the agent;
/// the TUI is a pure frontend that sends commands and projects shared client state.
pub(crate) async fn chat_with_daemon(connect_url: &str, attach: Option<&str>) -> Result<()> {
    let mut signals = TuiSignals::new()?;
    chat_with_daemon_until_signal(connect_url, attach, &mut signals).await
}

struct TuiSignals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

impl TuiSignals {
    fn new() -> Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    async fn recv(&mut self) {
        tokio::select! { _ = self.interrupt.recv() => {}, _ = self.terminate.recv() => {}, _ = self.hangup.recv() => {} }
    }
}

static TERMINAL_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PANIC_HOOK_ONCE: std::sync::Once = std::sync::Once::new();

fn restore_terminal() {
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::event::DisableMouseCapture,
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableFocusChange,
    );
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if TERMINAL_ACTIVE.swap(false, std::sync::atomic::Ordering::AcqRel) {
            restore_terminal();
        }
    }
}

async fn chat_with_daemon_until_signal(
    connect_url: &str,
    attach: Option<&str>,
    signals: &mut TuiSignals,
) -> Result<()> {
    let setup = async {
        let (client, updates) = crate::runtime::client::TuiClient::connect(connect_url).await?;

        if let Some(session_id) = attach {
            client
                .send(mew_protocol::ClientMessage::AttachSession {
                    session_id: session_id.into(),
                    client_kind: mew_protocol::ClientKind::Tui,
                })
                .await?;
        } else {
            client
                .send(mew_protocol::ClientMessage::NewSession {
                    cwd: Some(
                        std::env::current_dir()
                            .context("resolve terminal workspace")?
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    scratch: false,
                    client_kind: mew_protocol::ClientKind::Tui,
                })
                .await?;
        }

        let mut app = mew_tui::App::new();
        app.daemon_mode = true;
        app.attaching_session = true;
        // Load theme from state/config (best-effort; daemon client may not
        // have full config available).
        let state = mew_config::load_state().unwrap_or_default();
        let cfg = mew_config::load().unwrap_or_default();
        let theme_name = if !state.theme.is_empty() {
            &state.theme
        } else {
            &cfg.tui.theme
        };
        app.theme = mew_tui::theme::Theme::load(theme_name);
        app.sidebar_finished_ttl = cfg.tui.sidebar_finished_ttl_secs;
        app.status.model = "daemon".to_string();
        app.status.provider = "mewd".to_string();
        app.recent_models = state.recent_models.clone();

        // Request the session list so the sidebar rail is populated immediately.
        client
            .send(mew_protocol::ClientMessage::ListSessions {})
            .await?;
        // Request the model list so the model picker and thinking-variant
        // picker are populated in daemon mode.
        client
            .send(mew_protocol::ClientMessage::ListModels {})
            .await?;
        client
            .send(mew_protocol::ClientMessage::ListPluginCommands)
            .await?;

        Ok::<_, anyhow::Error>((client, updates, app))
    };
    let (client, mut updates, mut app) = tokio::select! {
        result = setup => result?,
        _ = signals.recv() => return Ok(()),
    };

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    crossterm::execute!(
        stdout,
        crossterm::terminal::EnterAlternateScreen,
        crossterm::event::EnableMouseCapture,
        crossterm::event::EnableBracketedPaste,
        crossterm::event::EnableFocusChange,
    )?;
    TERMINAL_ACTIVE.store(true, std::sync::atomic::Ordering::Release);
    let _terminal_guard = TerminalGuard;
    PANIC_HOOK_ONCE.call_once(|| {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if TERMINAL_ACTIVE.load(std::sync::atomic::Ordering::Acquire) {
                restore_terminal();
            }
            prev_hook(info);
        }));
    });
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;

    let (event_loop, mut event_rx) = mew_tui::EventLoop::new();
    event_loop.spawn();

    let mut last_event_was_tick = false;
    let mut last_title = String::new();

    // Construct PluginInfo — the daemon updates active_persona only.
    let plugin_info = Arc::new(std::sync::Mutex::new(crate::PluginInfo {
        active_persona: None,
    }));

    let result = loop {
        if !last_event_was_tick || app.needs_redraw() {
            app.acknowledge_visible_result();
            if let Err(e) = terminal.draw(|f| mew_tui::ui::draw(f, &mut app)) {
                break Err(anyhow::anyhow!("draw error: {}", e));
            }
            if !last_event_was_tick {
                let title = mew_tui::title::title_for_app(&app);
                if title != last_title {
                    mew_tui::title::set_terminal_title(&title);
                    last_title = title;
                }
            }
        }

        let event = tokio::select! {
            _ = signals.recv() => break Ok(()),
            ev = event_rx.recv() => match ev {
                Some(e) => Some(e),
                None => break Ok(()),
            },
            update = updates.recv() => {
                let Some(update) = update else { break Err(anyhow::anyhow!("client driver stopped")); };
                app.apply_client_update(&update.events,&update.state,update.changed_message.as_ref());
                if let Some((request_id,event)) = update.required_action {
                    app.handle_daemon_required_action(request_id,event);
                }
                for _ in 0..64 {
                    match updates.try_recv() {
                        Ok(next) => {
                            app.apply_client_update(&next.events,&next.state,next.changed_message.as_ref());
                            if let Some((request_id,event)) = next.required_action {
                                app.handle_daemon_required_action(request_id,event);
                            }
                        }
                        Err(_) => break,
                    }
                }
                last_event_was_tick = false;
                None
            }
        };

        let mut should_break = false;
        let mut queued_actions: Vec<mew_tui::events::Action> = Vec::new();
        if let Some(event) = event {
            last_event_was_tick = matches!(event, mew_tui::Event::Tick);
            match event {
                mew_tui::Event::Input(crossterm_event) => {
                    if let Some(action) =
                        mew_tui::events::handle_input_event(&mut app, crossterm_event)
                    {
                        let mut target = crate::runtime::daemon::DaemonTarget::new(client.clone());
                        let mut cx = crate::runtime::Ctx {
                            app: &mut app,
                            target: &mut target,
                            should_break: &mut should_break,
                            cat: None,
                            loaded_personas: &[],
                            plugin_info: &plugin_info,
                        };
                        let _flow = crate::runtime::handle_action(&mut cx, action).await;
                    }
                }
                mew_tui::Event::Agent(_) | mew_tui::Event::TurnFinished => {}
                mew_tui::Event::Quit => should_break = true,
                mew_tui::Event::Tick => {
                    app.tick();
                    app.clear_expired_alerts();
                }
            }

            if should_break {
                break Ok(());
            }

            // Drain remaining events before next render (coalesces rapid input).
            'drain: while let Ok(event) = event_rx.try_recv() {
                if !matches!(event, mew_tui::Event::Tick) {
                    last_event_was_tick = false;
                }
                match event {
                    mew_tui::Event::Input(crossterm_event) => {
                        if let Some(action) =
                            mew_tui::events::handle_input_event(&mut app, crossterm_event)
                        {
                            queued_actions.push(action);
                        }
                    }
                    mew_tui::Event::Agent(_) | mew_tui::Event::TurnFinished => {}
                    mew_tui::Event::Tick => {
                        app.tick();
                    }
                    mew_tui::Event::Quit => {
                        should_break = true;
                        break 'drain;
                    }
                }
            }
        }

        // If a turn just finished and there are queued messages, submit the
        // oldest one as a new turn.
        if app.pending_queued_send {
            app.pending_queued_send = false;
            if let Some(text) = app.pop_queued_message() {
                queued_actions.push(mew_tui::events::Action::SubmitQueued {
                    session_id: app.status.session_id.clone(),
                    text,
                });
            }
        }

        if let Some(action) = app.take_activity_request(std::time::Instant::now()) {
            queued_actions.push(action);
        }

        // Replay queued actions through handle_action.
        for action in queued_actions {
            let mut target = crate::runtime::daemon::DaemonTarget::new(client.clone());
            let mut cx = crate::runtime::Ctx {
                app: &mut app,
                target: &mut target,
                should_break: &mut should_break,
                cat: None,
                loaded_personas: &[],
                plugin_info: &plugin_info,
            };
            let flow = crate::runtime::handle_action(&mut cx, action).await;
            if matches!(flow, crate::runtime::Flow::Quit) {
                break;
            }
        }

        if should_break {
            break Ok(());
        }

        // Handle pending mouse-capture toggle (needs a Terminal reference).
        if app.pending_mouse_toggle {
            app.pending_mouse_toggle = false;
            toggle_mouse_capture(&mut app, &mut terminal).await;
        }
    };

    drop(_terminal_guard);
    mew_tui::title::set_terminal_title("mew");
    result
}

pub(crate) async fn chat_cmd(
    cfg: mew_config::Config,
    provider_flag: String,
    model_flag: Option<String>,
    _variant_flag: Option<String>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
) -> Result<()> {
    // The TUI talks to its owned daemon. The daemon owns the agent and serializes
    // turns, so concurrent-turn races cannot happen. The thinking variant is
    // a per-session UI setting and is not forwarded to the daemon.
    let _ = cfg;
    let mut signals = TuiSignals::new()?;
    let (url, mut daemon) = tokio::select! {
        result = spawn_daemon(&provider_flag, model_flag.as_deref(), raw, mode) => result?,
        _ = signals.recv() => return Ok(()),
    };
    let result = chat_with_daemon_until_signal(&url, None, &mut signals).await;
    daemon.shutdown().await;
    result
}

struct OwnedDaemon {
    child: std::process::Child,
    _runtime_dir: tempfile::TempDir,
}

impl OwnedDaemon {
    async fn shutdown(&mut self) {
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            tokio::time::sleep(DAEMON_POLL_INTERVAL).await;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for OwnedDaemon {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            #[cfg(unix)]
            if let Ok(pid) = i32::try_from(self.child.id()) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGTERM,
                );
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if self.child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(DAEMON_POLL_INTERVAL);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Probe whether a daemon is already healthy at the given WebSocket URL. A
/// successful connect (and immediate drop) means it's up.
async fn probe_daemon(url: &str) -> bool {
    let transport = mew_client_local::LocalWebSocketTransport::new(url);
    match mew_client_core::ClientEngine::connect(&transport).await {
        Ok(mut engine) => {
            let _ = engine.close().await;
            true
        }
        Err(_) => false,
    }
}

fn socket_directory_usable(directory: &std::path::Path) -> bool {
    let socket_capacity = unsafe { std::mem::zeroed::<libc::sockaddr_un>() }
        .sun_path
        .len();
    directory
        .join("mew.sock")
        .to_str()
        .is_some_and(|path| path.len() < socket_capacity)
}

/// Start an owned daemon on a private socket and wait for it to become healthy.
async fn spawn_daemon(
    provider_flag: &str,
    model_flag: Option<&str>,
    raw: bool,
    mode: mew_hooks::PermissionMode,
) -> Result<(String, OwnedDaemon)> {
    let exe = std::env::current_exe().context("resolve current executable")?;
    let runtime_dir = tempfile::Builder::new()
        .prefix("mew-")
        .tempdir()
        .context("create daemon runtime directory")?;
    let runtime_dir = if socket_directory_usable(runtime_dir.path()) {
        runtime_dir
    } else {
        tempfile::Builder::new()
            .prefix("mew-")
            .tempdir_in("/tmp")
            .context("create short daemon runtime directory")?
    };
    let socket = runtime_dir.path().join("mew.sock");
    let url = format!("ws://unix:{}", socket.display());
    let mut cmd = std::process::Command::new(&exe);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.arg("daemon")
        .arg("--socket")
        .arg(&socket)
        .arg("--pidfile")
        .arg(runtime_dir.path().join("mew.pid"));
    if raw {
        cmd.arg("--raw");
    }
    if !provider_flag.is_empty() {
        cmd.arg("--provider").arg(provider_flag);
    }
    if let Some(model) = model_flag {
        cmd.arg("--model").arg(model);
    }
    match mode {
        mew_hooks::PermissionMode::Permissive => {
            cmd.arg("--permissive");
        }
        mew_hooks::PermissionMode::Auto => {
            cmd.arg("--auto");
        }
        mew_hooks::PermissionMode::AutoPlus => {
            cmd.arg("--auto-plus");
        }
        mew_hooks::PermissionMode::Dangerous => {
            cmd.arg("--dangerously-skip-permissions");
        }
        mew_hooks::PermissionMode::Standard => {}
    }
    let child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("spawn daemon {exe:?} on {}", socket.display()))?;
    let mut daemon = OwnedDaemon {
        child,
        _runtime_dir: runtime_dir,
    };

    let deadline = Instant::now() + DAEMON_STARTUP_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(status) = daemon.child.try_wait()? {
            anyhow::bail!("daemon exited during startup: {status}");
        }
        if probe_daemon(&url).await {
            return Ok((url, daemon));
        }
        tokio::time::sleep(DAEMON_POLL_INTERVAL).await;
    }
    daemon.shutdown().await;
    anyhow::bail!(
        "spawned daemon did not become healthy at {url} within {DAEMON_STARTUP_TIMEOUT:?}"
    );
}

pub(crate) async fn toggle_mouse_capture(
    app: &mut mew_tui::App,
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
) {
    app.mouse_capture = !app.mouse_capture;
    if app.mouse_capture {
        let _ = crossterm::execute!(terminal.backend_mut(), crossterm::event::EnableMouseCapture);
        app.push_synthetic_message("mouse capture enabled (use /mouse to select text)".into());
    } else {
        let _ = crossterm::execute!(
            terminal.backend_mut(),
            crossterm::event::DisableMouseCapture,
        );
        app.push_synthetic_message(
            "mouse capture disabled \u{2014} native text selection enabled".into(),
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn pipe_to_command(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    let Ok(mut child) = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().is_ok_and(|status| status.success())
}

pub(crate) fn copy_to_clipboard(text: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = pipe_to_command("pbcopy", &[], text);
    }
    #[cfg(target_os = "linux")]
    {
        if !pipe_to_command("wl-copy", &[], text) {
            let _ = pipe_to_command("xclip", &["-selection", "clipboard"], text);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let escaped = text.replace('\'', "''");
        let _ = std::process::Command::new("powershell")
            .args([
                "-command",
                &format!(
                    "Add-Type -AssemblyName System.Windows.Forms; \
                     [System.Windows.Forms.Clipboard]::SetText('{}')",
                    escaped
                ),
            ])
            .output();
    }
}

/// Read image data from the system clipboard and save it to a temporary
/// PNG file. Returns the path to the temp file on success.
///
/// Returns `Err(message)` with a human-readable explanation when no image
/// is available or the platform tool is missing.
pub(crate) fn read_clipboard_image() -> Result<std::path::PathBuf, String> {
    let png_data = read_clipboard_image_bytes()?;
    let temp_dir = std::env::temp_dir();
    let filename = format!("mew-clipboard-{}.png", ulid::Ulid::new());
    let path = temp_dir.join(filename);
    std::fs::write(&path, &png_data).map_err(|e| format!("failed to write temp file: {e}"))?;
    Ok(path)
}

/// Platform-specific extraction of raw PNG bytes from the clipboard.
fn read_clipboard_image_bytes() -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        read_clipboard_image_macos()
    }
    #[cfg(target_os = "linux")]
    {
        read_clipboard_image_linux()
    }
    #[cfg(target_os = "windows")]
    {
        read_clipboard_image_windows()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Err("clipboard image paste is not supported on this platform".to_string())
    }
}

#[cfg(target_os = "macos")]
fn read_clipboard_image_macos() -> Result<Vec<u8>, String> {
    // Try `pngpaste` first — it's a clean, single-purpose tool.
    if let Ok(output) = std::process::Command::new("pngpaste").args(["-"]).output() {
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(output.stdout);
        }
    }

    // Fall back to `osascript` which is always available on macOS.
    // The AppleScript reads the clipboard's PNG data («class PNGf»)
    // and writes the raw bytes to a temp file, which we then read back.
    let script = r#"
set tmpPath to (POSIX path of (path to temporary items)) & "mew-clip-" & (do shell script "uuidgen") & ".png"
set pngData to the clipboard as «class PNGf»
set fh to open for access tmpPath as «class furl» with write permission
try
    set eof fh to 0
    write pngData to fh
    close access fh
    return tmpPath
on error
    try
        close access fh
    end try
    error "no image in clipboard"
end try
"#;
    let output = std::process::Command::new("osascript")
        .args(["-e", script])
        .output()
        .map_err(|e| format!("osascript failed: {e}"))?;
    if !output.status.success() {
        return Err("no image in clipboard".to_string());
    }
    let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path_str.is_empty() {
        return Err("no image in clipboard".to_string());
    }
    let path = std::path::PathBuf::from(&path_str);
    let data =
        std::fs::read(&path).map_err(|e| format!("failed to read clipboard temp file: {e}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(data)
}

#[cfg(target_os = "linux")]
fn read_clipboard_image_linux() -> Result<Vec<u8>, String> {
    // Try tools in order: wl-paste (Wayland), xclip (X11), xsel (X11).
    // Each outputs raw image bytes to stdout when available.
    let mut tried = Vec::new();

    // wl-paste
    if let Ok(output) = std::process::Command::new("wl-paste")
        .args(["-t", "image/png"])
        .output()
    {
        tried.push("wl-paste");
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(output.stdout);
        }
    } else {
        tried.push("wl-paste");
    }

    // xclip
    if let Ok(output) = std::process::Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "image/png", "-o"])
        .output()
    {
        tried.push("xclip");
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(output.stdout);
        }
    } else {
        tried.push("xclip");
    }

    // xsel — unlike xclip, xsel can't target a specific content type,
    // so it returns whatever is in the clipboard selection.  We guard
    // with a PNG magic-number check to avoid treating text as image data.
    if let Ok(output) = std::process::Command::new("xsel")
        .args(["--clipboard", "--output"])
        .output()
    {
        tried.push("xsel");
        if output.status.success()
            && !output.stdout.is_empty()
            && output.stdout.starts_with(b"\x89PNG")
        {
            return Ok(output.stdout);
        }
    } else {
        tried.push("xsel");
    }

    Err(format!(
        "no image in clipboard (tried {})",
        tried.join(", ")
    ))
}

#[cfg(target_os = "windows")]
fn read_clipboard_image_windows() -> Result<Vec<u8>, String> {
    // PowerShell: read clipboard image, save to temp as PNG, read back.
    // This is a two-step dance because PowerShell's clipboard API only
    // deals with files or streams, not raw stdout bytes easily.
    let ps = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$img = [System.Windows.Forms.Clipboard]::GetImage()
if ($img -eq $null) { exit 1 }
$temp = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "mew-clip-" + [guid]::NewGuid().ToString() + ".png")
$img.Save($temp, [System.Drawing.Imaging.ImageFormat]::Png)
Write-Output $temp
"#;
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", ps])
        .output()
        .map_err(|e| format!("powershell failed: {e}"))?;
    if !output.status.success() {
        return Err("no image in clipboard".to_string());
    }
    let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path_str.is_empty() {
        return Err("no image in clipboard".to_string());
    }
    let path = std::path::PathBuf::from(path_str);
    let data =
        std::fs::read(&path).map_err(|e| format!("failed to read clipboard temp file: {e}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::socket_directory_usable;
    use std::path::{Path, PathBuf};

    #[test]
    fn socket_directory_usable_accepts_short_utf8_dir() {
        assert!(socket_directory_usable(Path::new("/tmp/mew-test")));
    }

    #[test]
    fn socket_directory_usable_rejects_overlong_dir() {
        let long = PathBuf::from(format!("/tmp/{}", "long_directory_".repeat(12)));
        assert!(!socket_directory_usable(&long));
    }

    #[cfg(unix)]
    #[test]
    fn socket_directory_usable_rejects_non_utf8_dir() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/mew-\xff".to_vec()));
        assert!(!socket_directory_usable(&path));
    }
}
